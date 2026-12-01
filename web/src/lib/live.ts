// Pure helpers for the live view of a session: messages shown the moment they are
// sent (until the transcript has them) and the reply streaming in before the
// transcript file catches up.

import type { Approval } from '../types';

/** What `GET /api/sessions/{provider}/{id}/live` sends on every change. */
export interface LiveSnapshot {
  version: number;
  running: boolean;
  user: { text: string; at: number } | null;
  /** The reply message streaming now (or the last one, with `done`). */
  text: string;
  done: boolean;
  /** Counts reply messages: a new one replaces `text`. */
  segment: number;
  /** Approvals and questions the session waits on (owned sessions). */
  approvals?: Approval[];
  /** The conversation is being summarised now. */
  compacting?: boolean;
  /** The last summary (`at` 0: asked, not done yet). */
  compacted?: { at: number; auto: boolean; before: number | null; after: number | null } | null;
}

export type PendingState = 'sending' | 'sent' | 'failed';

export interface Pending {
  id: number;
  /** Session key (`provider:id`) the message went to. */
  key: string;
  text: string;
  at: number;
  state: PendingState;
  /** Matching user messages the transcript already had when this one was sent. */
  baseline: number;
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
  return want.length > 0 && normalize(transcript).includes(want);
}

const matches = (userTexts: string[], text: string) => userTexts.filter((u) => sameMessage(u, text)).length;

/** Add a message being sent; same-text messages already waiting raise its baseline. */
export function addPending(list: Pending[], p: Omit<Pending, 'baseline'>, userTexts: string[]): Pending[] {
  const waiting = list.filter((q) => q.key === p.key && q.state !== 'failed' && sameMessage(q.text, p.text)).length;
  return [...list, { ...p, baseline: matches(userTexts, p.text) + waiting }];
}

/**
 * Drop the messages of session `key` that the transcript now shows (more matches than
 * when sent) or that waited past the TTL. Failed ones stay until dismissed or retried.
 * Returns `list` itself when nothing changed.
 */
export function reconcilePending(list: Pending[], key: string, userTexts: string[], now: number): Pending[] {
  const out = list.filter((p) => {
    if (p.key !== key || p.state === 'failed') return true;
    if (p.state === 'sent' && now - p.at > PENDING_TTL_MS) return false;
    return matches(userTexts, p.text) <= p.baseline;
  });
  return out.length === list.length ? list : out;
}

/**
 * Whether the transcript already shows the live reply: one of the assistant messages
 * after the last user message starts like it. `pendingHere`: a sent message the
 * transcript lacks still, so its assistant messages are all older.
 */
/**
 * The part of a reply both copies share: the transcript masks paths and secrets
 * (the live text does not), so compare only what comes before the first path or
 * masked spot, at least a few words.
 */
function comparable(text: string): string {
  const n = normalize(text).slice(0, PREFIX);
  const cut = n.search(/[/\\⁣]|\[REDACTED\]/);
  return (cut >= 0 ? n.slice(0, cut) : n).trim();
}

export function caughtUp(liveText: string, blocks: { kind: string; text?: string }[], pendingHere: boolean): boolean {
  if (pendingHere) return false;
  if (!normalize(liveText)) return true;
  const want = comparable(liveText);
  for (let i = blocks.length - 1; i >= 0; i--) {
    const b = blocks[i];
    if (b.kind === 'user') break;
    // Too little before a path to tell replies apart: any reply after the prompt will do.
    if (b.kind === 'say' && (want.length < 6 || comparable(b.text ?? '').startsWith(want))) return true;
  }
  return false;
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
