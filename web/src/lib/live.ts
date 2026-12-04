// Pure helpers for the live view of a session: messages shown the moment they are
// sent (until the transcript has them) and the reply streaming in before the
// transcript file catches up.

import { Lru } from './share';
import type { Approval, ChatEvent } from '../types';

/** What `GET /api/sessions/{provider}/{id}/live` sends on every change. */
export interface LiveSnapshot {
  version: number;
  generation?: string;
  turn_id?: string;
  message_id?: string;
  end_reason?: 'completed' | 'interrupted';
  cut?: boolean;
  running: boolean;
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
  compacted?: { at: number; auto: boolean; before: number | null; after: number | null } | null;
}

export function isLiveSnapshot(value: unknown): value is LiveSnapshot {
  if (!value || typeof value !== 'object') return false;
  const s = value as Partial<LiveSnapshot>;
  return Number.isSafeInteger(s.version) && Number.isSafeInteger(s.segment) &&
    typeof s.text === 'string' && typeof s.running === 'boolean' && typeof s.done === 'boolean';
}

export const segmentKey = (s: LiveSnapshot) => `${s.generation ?? ''}:${s.segment}`;

export type PendingState = 'sending' | 'sent' | 'failed';

type EventCursor = Pick<ChatEvent, 'offset' | 'index'>;
const sentFrom = new Lru<string, { at: number; text: string; cursor: EventCursor }[]>(64);
const newestPages = new Lru<string, { cursor: EventCursor; events: WeakRef<ChatEvent[]> }>(64);

/** Remember only newest reads. An earlier-page read cannot acknowledge a send. */
export function observeNewestPage(key: string, events: ChatEvent[]) {
  const last = events.at(-1);
  const cursor = { offset: last?.offset ?? -1, index: last?.index ?? -1 };
  newestPages.set(key, { cursor, events: new WeakRef(events) });
}

/** Capture file positions once, before later pages or queued prompts move the tail. */
export function replyBoundary(session: string, snap: LiveSnapshot) {
  const events = newestPages.get(session)?.events.deref() ?? [];
  const last = events.at(-1);
  const key = (e: EventCursor) => `${e.offset}:${e.index}`;
  // A newer queued send must not take over the cursor of the reply in flight.
  const user = snap.user;
  const sent = user && (sentFrom.get(session) ?? []).filter(p =>
    sameMessage(user.text, p.text) && Math.abs(user.at - p.at) < PENDING_TTL_MS
  ).sort((a, b) => Math.abs(user.at - a.at) - Math.abs(user.at - b.at))[0];
  const cursor = sent ? sent.cursor : undefined;
  let prompt: string | undefined;
  for (let i = events.length - 1; i >= 0; i--) {
    const event = events[i];
    if (event.kind === 'user' && (!cursor || after(event, cursor)) &&
        (!snap.user || sameMessage(event.text, snap.user.text))) {
      prompt = key(event);
      break;
    }
  }
  return { prompt, sentAfter: cursor && key(cursor), tail: !snap.done && last ? key(last) : undefined, exclusive: !snap.text };
}

export function forgetNewestPages() {
  newestPages.clear();
  sentFrom.clear();
}

function after(event: EventCursor, cursor: EventCursor): boolean {
  return event.offset > cursor.offset || (event.offset === cursor.offset && event.index > cursor.index);
}

export interface Pending {
  id: number;
  /** Session key (`provider:id`) the message went to. */
  key: string;
  text: string;
  at: number;
  state: PendingState;
  /** Last event observed before this send. */
  cursor?: EventCursor;
  error?: string;
}

/** A sent message the transcript never shows (redacted, rewritten) stops waiting after this. */
export const PENDING_TTL_MS = 2 * 60_000;
/** Compared from the start: transcripts clip long events, and context may be prepended. */
const PREFIX = 160;

export const normalize = (s: string) => s.replace(/\s+/g, ' ').trim();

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

function maskedRest(parts: string[], typed: string, start: number, sharedBefore: number): boolean {
  let at = start;
  let shared = sharedBefore;
  for (let i = 1; i < parts.length; i++) {
    const last = i === parts.length - 1;
    const clipped = last && parts[i].endsWith('…');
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
    if (!last) return false;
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
  return shared > 0;
}

/** Capture the newest event before sending, independently of older pages in the pane. */
export function addPending(list: Pending[], p: Pending, _userTexts: string[]): Pending[] {
  const cursor = newestPages.get(p.key)?.cursor;
  if (cursor) sentFrom.set(p.key, [...(sentFrom.get(p.key) ?? []).slice(-15), { at: p.at, text: p.text, cursor }]);
  return [...list, { ...p, cursor }];
}

/**
 * Drop the messages of session `key` that the transcript now shows (more matches than
 * when sent) or that waited past the TTL. Failed ones stay until dismissed or retried.
 * Returns `list` itself when nothing changed.
 */
export function reconcilePending(list: Pending[], key: string, _userTexts: string[], now: number): Pending[] {
  if (!list.length) return list;
  const page = newestPages.get(key)?.events.deref();
  const consumed = new Set<ChatEvent>();
  const reserved = new Set<ChatEvent>();
  let changed = false;
  const out: Pending[] = [];
  for (const p of list) {
    if (p.key !== key || p.state === 'failed') {
      out.push(p);
      continue;
    }
    if (p.state === 'sent' && now - p.at > PENDING_TTL_MS) {
      changed = true;
      continue;
    }
    let cursor = p.cursor;
    let acknowledged = false;
    for (const event of page ?? []) {
      if (event.kind !== 'user') continue;
      // A new session can receive its first send before its first page arrives.
      const newer = cursor ? after(event, cursor) : Date.parse(event.timestamp) >= p.at;
      if (!newer || !sameMessage(event.text, p.text)) continue;
      if (consumed.has(event)) {
        cursor = { offset: event.offset, index: event.index };
        continue;
      }
      // Keep an in-flight send until its outcome (and possible retry) is known.
      if (reserved.has(event)) break;
      if (p.state === 'sending') {
        reserved.add(event);
        break;
      }
      consumed.add(event);
      acknowledged = true;
      break;
    }
    if (!acknowledged) out.push(cursor === p.cursor ? p : { ...p, cursor });
    changed ||= acknowledged || cursor !== p.cursor;
  }
  return changed ? out : list;
}

type ReplyBlock = { kind: string; key?: string; text?: string; message_id?: string; step_index?: number; turn_id?: string; truncated?: boolean };
interface MatchOptions {
  since?: number;
  previous?: string;
  message_id?: string;
  turn_id?: string;
  until?: number;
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
  { since = -1, previous, message_id, turn_id, until = blocks.length }: MatchOptions = {},
): ReplyBlock | undefined {
  if (!liveText.trim()) return;
  let start = Math.min(until, blocks.length);
  while (start > 0 && blocks[start - 1].kind !== 'user') start--;
  const want = normalize(liveText);
  let skipPrevious = normalize(previous ?? '');
  for (let i = start; i < until; i++) {
    const block = blocks[i];
    if (block.kind !== 'say' || block.truncated) continue;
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
