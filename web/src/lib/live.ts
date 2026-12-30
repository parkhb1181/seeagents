// Pure helpers for the live view of a session: messages shown the moment they are
// sent (until the transcript has them) and the reply streaming in before the
// transcript file catches up.

import { api } from '../api';
import { newReceiptId, writeRecoveryRow } from './recoveryStorage';
import { Lru } from './share';
import type { Approval, ChatEvent, PlanStep } from '../types';
import { ATX_HEADING } from './blocks';

/** What `GET /api/sessions/{provider}/{id}/live` sends on every change. */
export interface LiveSnapshot {
  recovered_at?: number;
  version: number;
  generation?: string;
  turn_id?: string;
  message_id?: string;
  end_reason?: 'completed' | 'interrupted';
  cut?: boolean;
  running: boolean;
  running_tools?: { item_id: string; name: string; message?: string; elapsed_seconds?: number }[];
  /** The step list of the turn (Codex). */
  plan?: PlanStep[];
  turn_health?: { last_progress_at: number; provider_active: boolean };
  user: { text: string; at: number } | null;
  /** The reply message streaming now (or the last one, with `done`). */
  text: string;
  done: boolean;
  awaiting_record?: boolean;
  /** Counts reply messages: a new one replaces `text`. */
  segment: number;
  /** Approvals and questions the session waits on (owned sessions). */
  approvals?: Approval[];
  /** The conversation is being summarised now. */
  compacting?: boolean;
  /** The last summary (`at` 0: asked, not done yet). */
  /** What the agent thinks the user may say next (Claude), after a turn. */
  suggestion?: string;
  compacted?: { at: number; auto: boolean; before: number | null; after: number | null } | null;
  /** Claude's background tasks (a build, a dev server) running in the session's process. */
  background_tasks?: number;
}

export function isLiveSnapshot(value: unknown): value is LiveSnapshot {
  if (!value || typeof value !== 'object') return false;
  const s = value as Partial<LiveSnapshot>;
  return Number.isSafeInteger(s.version) && Number.isSafeInteger(s.segment) &&
    typeof s.text === 'string' && typeof s.running === 'boolean' && typeof s.done === 'boolean';
}

export const segmentKey = (s: LiveSnapshot) => `${s.generation ?? ''}:${s.turn_id ?? ''}:${s.segment}`;

export type PendingState = 'sending' | 'sent' | 'failed' | 'unconfirmed';

export type EventCursor = Pick<ChatEvent, 'offset' | 'index' | 'step_index'>;

function eventCursor(event: ChatEvent): EventCursor {
  return { offset: event.offset, index: event.index, ...(event.step_index === undefined ? {} : { step_index: event.step_index }) };
}
const sentFrom = new Lru<string, { at: number; text: string; cursor: EventCursor }[]>(64);
const newestPages = new Lru<string, { cursor?: EventCursor; hasOlder: boolean; events: WeakRef<ChatEvent[]> }>(64);

/** Remember only newest reads. An earlier-page read cannot acknowledge a send. */
export function observeNewestPage(key: string, events: ChatEvent[], hasOlder = false) {
  const last = events.at(-1);
  newestPages.set(key, { cursor: last && eventCursor(last), hasOlder, events: new WeakRef(events) });
}

/** Capture file positions once, before later pages or queued prompts move the tail. */
export function replyBoundary(session: string, snap: LiveSnapshot) {
  const events = newestPages.get(session)?.events.deref() ?? [];
  const last = events.at(-1);
  // A newer queued send must not take over the cursor of the reply in flight.
  const user = snap.user;
  const sent = user && (sentFrom.get(session) ?? []).filter(p =>
    sameMessage(user.text, p.text) && Math.abs(user.at - p.at) < REPLY_CORRELATION_MS
  ).sort((a, b) => Math.abs(user.at - a.at) - Math.abs(user.at - b.at))[0];
  const cursor = sent ? sent.cursor : undefined;
  let prompt: EventCursor | undefined;
  for (let i = events.length - 1; i >= 0; i--) {
    const event = events[i];
    if (event.kind === 'user' && (!cursor || after(event, cursor)) &&
        (!snap.user || sameMessage(event.text, snap.user.text))) {
      prompt = eventCursor(event);
      break;
    }
  }
  return { prompt, sentAfter: cursor, tail: !snap.done && last ? eventCursor(last) : undefined, exclusive: !snap.text };
}

export function forgetNewestPages() {
  newestPages.clear();
  sentFrom.clear();
}

export function after(event: EventCursor, cursor: EventCursor): boolean {
  // agy's JSONL can be rewritten as earlier steps grow. A shifted byte offset
  // is not a new provider step (and cannot acknowledge a repeated prompt).
  if (event.step_index !== undefined && cursor.step_index !== undefined) {
    return event.step_index > cursor.step_index ||
      (event.step_index === cursor.step_index && event.index > cursor.index);
  }
  return event.offset > cursor.offset || (event.offset === cursor.offset && event.index > cursor.index);
}

export interface Pending {
  receipt?: string;
  fork?: boolean;
  /** The server recorded a fork destination for this receipt. */
  resolved?: boolean;
  id: number;
  /** Session key (`provider:id`) the message went to. */
  key: string;
  text: string;
  /** Actual submitted text, including composer context and attachment notes. */
  recordText?: string;
  at: number;
  state: PendingState;
  /** Last event observed before this send. */
  cursor?: EventCursor;
  error?: string;
  /** Failed, and the same again would fail too: offered for the composer instead of Retry. */
  copy?: boolean;
  /** Failed before a restart, which only lost its retry: it can be sent again. */
  restored?: boolean;
}

/** Timestamp tolerance for associating a reply with its send, not an outbox expiry. */
export const REPLY_CORRELATION_MS = 2 * 60_000;
/** Compared from the start: transcripts clip long events, and context may be prepended. */
const PREFIX = 160;

/** Records drop ANSI sequences and control characters but keep `\t` and `\n`
 * (src/board/redact.rs `ANSI`, `CONTROL`): drop them from typed text too. */
const ANSI = /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\))/g;
const CONTROL = /[\x00-\x08\x0b-\x1f\x7f-\x9f]/g;

export const normalize = (s: string) => s.replace(ANSI, '').replace(CONTROL, '').replace(/\s+/g, ' ').trim();

/** Whether a transcript user message is the one typed as `typed`. */
export function sameMessage(transcript: string, typed: string): boolean {
  const want = normalize(typed).slice(0, PREFIX);
  if (!want) return false;
  const have = normalize(transcript);
  return have.includes(want) || maskedSame(have, normalize(typed));
}

const MASK = '[REDACTED]';

/**
 * Whether a redacted transcript message is `typed` with its secrets masked: each
 * masked spot stands for some text. Context may come before the typed text (masked
 * spots in it included), the transcript may be clipped (` …`) at the end, and an
 * attachment note (` [Image: …]`) may follow. Without this the typed copy, secrets
 * and all, would stay on screen beside the masked one until it expired.
 */
function maskedSame(have: string, typed: string): boolean {
  const parts = have.split(MASK);
  // The typed text starts in part `from`; the parts before it are context.
  for (let from = 0; from < parts.length - 1; from++) {
    if (maskedFrom(parts.slice(from), typed)) return true;
  }
  return false;
}

/**
 * What a masked spot can stand for: one word, or a quoted value, a PEM block or a
 * phone number (the only masked values with spaces). So a mask never swallows prose,
 * and an unrelated message cannot line up with a few shared characters.
 */
const maskable = (text: string) =>
  text.length > 0 &&
  (!/\s/.test(text) || /^["']/.test(text) || text.startsWith('-----BEGIN') || /^[+(\d][\d\s().+-]*$/.test(text));

const literal = (text: string) => text.replace(/\s/g, '').length;

function maskedFrom(parts: string[], typed: string): boolean {
  const first = parts[0];
  // Every end of the first part that starts the typed text, longest first (none: context only).
  for (let k = Math.min(first.length, typed.length); k >= 0; k--) {
    if (!typed.startsWith(first.slice(first.length - k))) continue;
    if (maskedRest(parts, typed, k, literal(typed.slice(0, k)))) return true;
  }
  return false;
}

function maskedRest(parts: string[], typed: string, start: number, sharedBefore: number, exact = false, allowClipping = true): boolean {
  let at = start;
  let shared = sharedBefore;
  for (let i = 1; i < parts.length; i++) {
    const last = i === parts.length - 1;
    const clipped = allowClipping && last && parts[i].endsWith('…');
    const part = clipped ? parts[i].slice(0, -1).trimEnd() : parts[i];
    if (!part) {
      // Two masked spots in a row: the next span covers both. At the end: the typed text ends masked.
      if (!last) continue;
      return maskable(typed.slice(at)) && (shared > 0 || parts.every((p) => !p.trim()));
    }
    const found = typed.indexOf(part, at + 1);
    if (found >= 0) {
      if (!maskable(typed.slice(at, found))) return false;
      at = found + part.length;
      shared += literal(part);
      continue;
    }
    if (!last || exact) return false;
    // The typed text ends inside the last part: what follows it there is clipped
    // away or an attachment note the agent added (` [Image: …]`).
    for (let j = at + 1; j <= typed.length; j++) {
      const tail = typed.slice(j);
      if (!part.startsWith(tail) || !maskable(typed.slice(at, j))) continue;
      const after = part.slice(tail.length);
      if (clipped || /^\s*[[<]/.test(after)) return shared + literal(tail) > 0;
    }
    return false;
  }
  return shared > 0 && (!exact || at === typed.length || allowClipping && parts.at(-1)?.endsWith('…') === true);
}

/** Capture the newest event synchronously, before dispatching the send. */
export function addPending(list: Pending[], p: Pending, displayed: ChatEvent[]): Pending[] {
  const last = displayed.at(-1);
  const newest = newestPages.get(p.key);
  // An empty scan with older history is not an empty transcript. Keep the
  // visible boundary, or use timestamps if no visible boundary is known.
  let cursor = newest?.cursor;
  if (cursor) {
    // A delayed/304 observation must not move the boundary behind what the
    // pane already displayed when the user pressed Send.
    if (last && after(last, cursor)) cursor = eventCursor(last);
  } else if (newest && !newest.hasOlder) {
    // A genuinely empty newest page can also mean a shortened transcript.
    // Do not acknowledge old displayed records with a reset byte cursor.
    if (!last) cursor = { offset: -1, index: -1 };
  } else if (last) {
    cursor = eventCursor(last);
  }
  if (cursor) sentFrom.set(p.key, [...(sentFrom.get(p.key) ?? []).slice(-15), { at: p.at, text: p.text, cursor }]);
  return [...list, { ...p, cursor }];
}

// The server takes these runs out of a message (Claude's become tool cards).
const SHELL_RUN = /<bash-input>.*?<\/bash-input>(?:\s*<bash-stdout>.*?<\/bash-stdout>)?(?:\s*<bash-stderr>.*?<\/bash-stderr>)?(?:\s*\(exit code [^)]*\))?/gs;

/** A loose substring/prefix match is fine for locating a live reply's turn,
 * but not for permanently acknowledging a user send. Compare the full body,
 * allowing only actual clipping/redaction and known composer context. */
function pendingMatches(event: ChatEvent, p: Pending): boolean {
  const have = normalize(event.text);
  if (!have) return false;
  const clipped = event.truncated && have.endsWith('…');
  const candidates = [p.text];
  if (p.recordText) {
    candidates.push(p.recordText);
    if (p.recordText.startsWith('<bash-input>'))
      candidates.push(p.recordText.replace(SHELL_RUN, ''));
  }
  for (const text of candidates) {
    const want = normalize(text);
    if (!want) continue;
    if (have === want || clipped && want.startsWith(have.slice(0, -1).trimEnd())) return true;
    if (have.includes(MASK)) {
      const parts = have.split(MASK);
      if (want.startsWith(parts[0]) &&
          maskedRest(parts, want, parts[0].length, literal(parts[0]), true, Boolean(event.truncated))) return true;
    }
  }
  return false;
}

const isSlashCommand = (text: string) => /^\/[^\s/]+(\s|$)/.test(text.trim());

/** Without a file cursor: whether `event` was written after a send at `at`. The
 * record's time is the agent host's clock and `at` this device's (a phone's clock
 * can be ahead of the PC's), so allow the same slack as reply correlation. */
const recordedSince = (event: ChatEvent, at: number) => Date.parse(event.timestamp) >= at - REPLY_CORRELATION_MS;

/**
 * Match one displayed user record to at most one local send, in send order.
 * A fetched (but not committed) page, elapsed time, or a live turn boundary is
 * never evidence that a prompt is visible. Reserve records for in-flight sends
 * too, so a second identical send cannot consume the first one's record.
 */
function matchPending(list: Pending[], events: ChatEvent[], key?: string) {
  const users = events.filter(e => e.kind === 'user' && e.text.trim());
  const consumed = new Set<ChatEvent>();
  const matched = new Map<number, string>();
  let changed = false;
  const kept = new Map<number, Pending>();
  // An unconfirmed send may never have arrived. Sent again, the one record belongs to
  // the send the server accepted; the unconfirmed one stays for the user to settle.
  const order = [...list.filter(p => p.state !== 'unconfirmed'), ...list.filter(p => p.state === 'unconfirmed')];
  for (const p of order) {
    if ((key !== undefined && p.key !== key) || p.state === 'failed') {
      kept.set(p.id, p);
      continue;
    }
    let cursor = p.cursor;
    for (const event of users) {
      // A newly created/forked session may receive a send before its first page.
      const newer = cursor ? after(event, cursor) : p.state === 'unconfirmed' ? Date.parse(event.timestamp) >= p.at - 1000 : recordedSince(event, p.at);
      if (!newer || !pendingMatches(event, p)) continue;
      if (consumed.has(event)) {
        // Persist this reservation even after the earlier send is removed,
        // or a later poll could use the same event to acknowledge this send.
        cursor = eventCursor(event);
        continue;
      }
      consumed.add(event);
      matched.set(p.id, `${event.offset}:${event.index}`);
      break;
    }
    // Claude records a slash command as a wrapper the server hides, so no user
    // record ever matches it. An accepted one is done once anything newer is shown.
    if (p.state === 'sent' && !matched.has(p.id) && isSlashCommand(p.text)) {
      const next = events.find(e => cursor ? after(e, cursor) : recordedSince(e, p.at));
      if (next) matched.set(p.id, `${next.offset}:${next.index}`);
    }
    if ((p.state === 'sent' || p.state === 'unconfirmed') && matched.has(p.id)) {
      changed = true;
      continue;
    }
    kept.set(p.id, cursor === p.cursor ? p : { ...p, cursor });
    changed ||= cursor !== p.cursor;
  }
  return { matched, remaining: changed ? list.flatMap(p => kept.get(p.id) ?? []) : list };
}

/** Replace a pending bubble with its recorded bubble in the same render,
 * even if the send's HTTP response has not arrived yet. */
export function projectPending(list: Pending[], events: ChatEvent[]) {
  const records = list.length ? matchPending(list, events).matched : new Map<number, string>();
  const visible = records.size ? list.filter(p => !records.has(p.id)) : list;
  return { visible, records };
}

/** Forget only accepted sends whose record is actually in the displayed history. */
export function reconcilePending(list: Pending[], key: string, events: ChatEvent[]): Pending[] {
  return list.length ? matchPending(list, events, key).remaining : list;
}

/** Keep the optimistic view independent of any pane; production sends also have a durable receipt. */
export function createPendingOutbox(durable = false) {
  const forgotten = new Lru<string, boolean>(4096);
  let list: Pending[] = [];
  let seq = 0;
  const retries = new Map<number, () => void>();
  const subs = new Set<() => void>();
  const commit = (next: Pending[]) => {
    if (next === list) return;
    if (durable) {
      const before = new Map(list.map(p => [p.id, p]));
      const retained = new Set(next.map(p => p.id));
      for (const p of next) {
        if (p.receipt && before.get(p.id) !== p) {
          writeRecoveryRow(p.key, p.receipt, p);
          const old = before.get(p.id);
          if (old && old.key !== p.key) writeRecoveryRow(old.key, p.receipt);
        }
      }
      for (const p of list) if (p.receipt && !retained.has(p.id)) {
        forgotten.set(p.receipt, true);
        writeRecoveryRow(p.key, p.receipt);
        void api.acknowledgeReceipt(p.receipt).catch(() => {});
      }
    }
    list = next;
    for (const fn of subs) fn();
  };
  const update = (id: number, fn: (p: Pending) => Pending) => {
    if (list.some(p => p.id === id)) commit(list.map(p => p.id === id ? fn(p) : p));
  };
  return {
    get: () => list,
    restore(local: Pending[], server: Pending[] = []) {
      const added: Pending[] = [];
      const known = new Map(list.map(p => [p.receipt, p.key]));
      // Only server receipts can correct a fork whose response was lost.
      const resolved = new Map(server.filter(p => p.resolved).map(p => [p.receipt, p.key]));
      const current = list.map(p => {
        const key = p.receipt && resolved.get(p.receipt);
        return key && key !== p.key && p.state === 'unconfirmed' ? { ...p, key, resolved: true, cursor: undefined } : p;
      });
      for (const p of [...local, ...server]) {
        if (!p.receipt) continue;
        const target = resolved.get(p.receipt);
        if (target && target !== p.key) {
          // commit handles the saved copy of any entry still in memory.
          if (durable && known.get(p.receipt) !== p.key) writeRecoveryRow(p.key, p.receipt);
          continue;
        }
        if (known.has(p.receipt)) continue;
        if (forgotten.get(p.receipt)) {
          // Discarded here, but the server did not hear of it: it would be back after a restart.
          void api.acknowledgeReceipt(p.receipt).catch(() => {});
          continue;
        }
        known.set(p.receipt, p.key);
        // One that failed for certain stays so; its Retry went with the window.
        added.push({ ...p, id: ++seq, ...(p.state === 'failed' ? { copy: true, restored: true } : { state: 'unconfirmed' }), cursor: p.cursor ?? undefined });
      }
      if (added.length) commit([...current, ...added].sort((a, b) => a.at - b.at));
      else if (current.some((p, i) => p !== list[i])) commit(current);
    },
    interrupt(key: string) {
      if (list.some(p => p.key === key && p.state === 'sent'))
        commit(list.map(p => p.key === key && p.state === 'sent' ? { ...p, state: 'unconfirmed' } : p));
    },
    uncertain(id: number) { update(id, p => ({ ...p, state: 'unconfirmed' })); },
    subscribe(fn: () => void) {
      subs.add(fn);
      return () => { subs.delete(fn); };
    },
    add(key: string, text: string, recordText: string, displayed: ChatEvent[], receiptId?: string, fork?: boolean) {
      const previous = receiptId && list.find(p => p.receipt === receiptId && p.key === key);
      if (previous) return previous.id;
      const id = ++seq;
      commit(addPending(list, { id, key, text, recordText, fork, ...(durable ? { receipt: receiptId ?? newReceiptId() } : {}), at: Date.now(), state: 'sending' }, displayed));
      return id;
    },
    sent(id: number, key: string) {
      retries.delete(id);
      update(id, p => ({ ...p, key, state: 'sent', error: undefined, fork: undefined,
        // A fork has its own transcript positions, not the source's cursor.
        cursor: p.key === key ? p.cursor : undefined }));
    },
    failed(id: number, error: string, retry?: () => void) {
      if (!list.some(p => p.id === id)) return;
      if (retry) retries.set(id, retry);
      else retries.delete(id);
      update(id, p => ({ ...p, state: 'failed', error, copy: !retry, restored: undefined }));
    },
    retry(id: number, displayed: ChatEvent[]) {
      const again = retries.get(id);
      if (!again) return;
      update(id, p => addPending([], { ...p, state: 'sending', at: Date.now(), error: undefined }, displayed)[0]);
      again();
    },
    discard(id: number) {
      retries.delete(id);
      commit(list.filter(p => p.id !== id));
    },
    reconcile(key: string, events: ChatEvent[]) {
      commit(reconcilePending(list, key, events));
    },
  };
}

export const pendingOutbox = createPendingOutbox(true);

/** A message without a retry of its own that can be sent again as a new one. One that was
 * to start a branch cannot: it goes through the composer, which sends it as a branch. */
export const resendable = (p: Pending): boolean =>
  (p.state === 'unconfirmed' || p.state === 'failed' && Boolean(p.restored)) && !(p.fork && !p.resolved);

type ReplyBlock = { kind: string; key?: string; text?: string; message_id?: string; step_index?: number; turn_id?: string; truncated?: boolean };
interface MatchOptions {
  since?: number;
  previous?: string;
  message_id?: string;
  turn_id?: string;
  until?: number;
  /** A record cut short (`truncated`) counts when the live text continues it. Only
   * where the full body is not fetched for the newest reply (the phone). */
  clipped?: boolean;
}

/** Some older transcripts mark a hidden path with invisible separators. Only
 * that part of a single path word may differ; compare all surrounding prose. */
function coversMaskedPath(have: string, want: string): boolean {
  if (!have.includes('\u2063') && !have.includes(MASK)) return false;
  const words = have.split(' ');
  const live = want.split(' ');
  if (words.length < live.length) return false;
  return live.every((word, i) => {
    const saved = words[i];
    if (saved === word) return true;
    const mask = /\u2063[^\u2063]+\u2063|\[REDACTED\]/.exec(saved);
    if (!mask || (mask[0] !== MASK && !/[/\\]/.test(word))) return false;
    const prefix = saved.slice(0, mask.index);
    const suffix = saved.slice(mask.index + mask[0].length);
    return word.length > prefix.length + suffix.length && word.startsWith(prefix) && word.endsWith(suffix);
  });
}

/** Find the actual file record that covers the entire observed reply. Live and
 * transcript text both come from the server under the same redaction setting. */
export function replyRecord(
  liveText: string, blocks: ReplyBlock[], pendingHere: boolean,
  { since = -1, previous, message_id, turn_id, until = blocks.length, clipped }: MatchOptions = {},
): ReplyBlock | undefined {
  if (!liveText.trim()) return;
  let start = Math.min(until, blocks.length);
  while (start > 0 && blocks[start - 1].kind !== 'user') start--;
  const want = normalize(liveText);
  let skipPrevious = normalize(previous ?? '');
  for (let i = start; i < until; i++) {
    const block = blocks[i];
    if (block.kind !== 'say' || block.truncated && !clipped) continue;
    if (turn_id && block.turn_id && turn_id !== block.turn_id) continue;
    // Antigravity's ACP messageId and JSONL step_index are independent.
    const fileId = message_id?.startsWith('step:') && block.step_index !== undefined
      ? `step:${block.step_index}` : block.message_id;
    if (message_id && fileId && message_id !== fileId) continue;
    const identified = Boolean(message_id && message_id === fileId);
    if (pendingHere && !identified) continue;
    const have = normalize(block.text ?? '');
    if (!identified && i < since) {
      if (have === skipPrevious) skipPrevious = '';
      continue;
    }
    if (!identified && skipPrevious && have === skipPrevious) {
      skipPrevious = '';
      continue;
    }
    if (block.truncated) {
      // The record holds the start of the reply and a `…` where it was cut.
      const kept = have.endsWith('…') ? have.slice(0, -1).trimEnd() : '';
      if (kept && want.startsWith(kept)) return block;
      continue;
    }
    if (have === want || have.startsWith(want) && (identified || want.length >= 6 || since >= 0)) return block;
    // A provider's completed item may rewrite its wording. A shorter copy can
    // still be a partial file write, even with the right id.
    if (identified && have.length >= want.length || coversMaskedPath(have, want)) return block;
  }
}

export function caughtUp(liveText: string, blocks: ReplyBlock[], pending: boolean, options?: MatchOptions): boolean {
  return Boolean(replyRecord(liveText, blocks, pending, options));
}

/**
 * Where a reply message began in the transcript, as `caughtUp`'s `since`: the index
 * after the block with key `afterKey` (the last one when the message began; `null`
 * for an empty transcript). -1 when unknown or that block is gone.
 */
export function sinceIndex(blocks: { key: string }[], afterKey: string | null | undefined): number {
  if (afterKey === undefined) return -1;
  if (afterKey === null) return 0;
  for (let i = blocks.length - 1; i >= 0; i--) if (blocks[i].key === afterKey) return i + 1;
  return -1;
}

/** Frames a burst is spread over: big bursts catch up fast, small ones flow evenly. */
const SPREAD_FRAMES = 12;

/**
 * How many characters to reveal this frame: `max(1, ceil(backlog / 12))`, or as much
 * as `frames` such frames would have shown (a throttled window ticks less often).
 * `finishInFrames`: the turn ended, so the rest must be out within that many frames.
 */
export function revealStep(backlog: number, finishInFrames?: number, frames = 1): number {
  if (backlog <= 0) return 0;
  let left = backlog;
  for (let i = 0; i < frames && left > 0; i++) left -= Math.max(1, Math.ceil(left / SPREAD_FRAMES));
  let n = backlog - Math.max(0, left);
  if (finishInFrames !== undefined) n = Math.max(n, Math.ceil((backlog * frames) / Math.max(1, finishInFrames)));
  return Math.min(n, backlog);
}

/** Cut `text` at `n` without splitting a surrogate pair. */
export function cutAt(text: string, n: number): number {
  if (n <= 0 || n >= text.length) return Math.max(0, Math.min(n, text.length));
  const c = text.charCodeAt(n);
  return c >= 0xdc00 && c <= 0xdfff ? n + 1 : n;
}

/**
 * Split streaming Markdown into finished paragraphs (they never change again, so each
 * renders once) and the growing tail. Breaks only at blank lines outside code fences.
 */
export function splitStable(text: string): { done: string[]; tail: string } {
  const lines = text.split('\n');
  const done: string[] = [];
  let fence: string | null = null;
  let start = 0;
  // The last line may still grow: a blank line counts once a line follows it.
  for (let i = 0; i < lines.length - 1; i++) {
    const line = lines[i];
    const m = /^\s{0,3}(`{3,}|~{3,})/.exec(line);
    if (m) {
      const mark = m[1];
      if (fence === null) fence = mark;
      else if (mark[0] === fence[0] && mark.length >= fence.length) fence = null;
      continue;
    }
    if (fence === null && line.trim() === '' && i > start) {
      const chunk = lines.slice(start, i).join('\n');
      if (chunk.trim()) done.push(chunk);
      start = i + 1;
    } else if (fence === null && line.trim() === '' && i === start) {
      start = i + 1;
    } else if (fence === null && ATX_HEADING.test(line)) {
      const chunk = lines.slice(start, i).join('\n');
      if (chunk.trim()) done.push(chunk);
      done.push(line);
      start = i + 1;
    }
  }
  return { done, tail: lines.slice(start).join('\n') };
}

/** Reuse completed Markdown paragraphs when a streamed reply only grows. A
 * rewrite resets the parser; the unconfirmed tail is always parsed again. */
export function extendStable(previous: { text: string; done: string[]; tail: string }, text: string) {
  if (previous.text === text) return previous;
  if (!text.startsWith(previous.text)) return { text, ...splitStable(text) };
  const next = splitStable(previous.tail + text.slice(previous.text.length));
  return { text, done: next.done.length ? [...previous.done, ...next.done] : previous.done, tail: next.tail };
}

/** Read complete SSE frames without losing a CRLF split between network chunks. */
export function sseFrames(buffer: string): { data: string[]; ids: string[]; rest: string } {
  const data: string[] = [];
  const ids: string[] = [];
  let match: RegExpExecArray | null;
  const separator = /\r?\n\r?\n/g;
  let start = 0;
  while ((match = separator.exec(buffer))) {
    const lines = buffer.slice(start, match.index).split(/\r?\n/);
    const value = lines
      .filter(line => line.startsWith('data:')).map(line => line.slice(5).replace(/^ /, '')).join('\n');
    if (value) {
      data.push(value);
      ids.push(lines.find(line => line.startsWith('id:'))?.slice(3).trim() ?? '');
    }
    start = separator.lastIndex;
  }
  return { data, ids, rest: buffer.slice(start) };
}

/**
 * A suggested next message the composer may offer. One it would run as a shell command
 * (`!…`) or an app command (`/…`) is not offered: Tab and Enter must only ever send text.
 */
export const offeredText = (text?: string): string | undefined => {
  const next = text?.trim();
  return next && !/^[!/]/.test(next) ? next : undefined;
};
