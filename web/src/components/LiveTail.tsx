import { sha256 } from '@noble/hashes/sha256';
import { bytesToHex } from '@noble/hashes/utils';
import { api } from '../api';
import type { BoardProvider } from '../types';
import { MaskedContent } from './MaskedContent';
import { createContext, memo, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactElement } from 'react';
import { RotateCcw } from 'lucide-react';
import { Button } from './common';
import { AuthHelpContext, AuthNotice } from './AuthNotice';
import { isAuthFailure, isTurnFailure } from '../lib/authFailure';
import { useT } from '../i18n';
import { ATX_HEADING, streamBlocks, type StreamBlocks, type Block } from '../lib/blocks';
import { after, normalize, REPLY_CORRELATION_MS, replyRecord, resendable, sameMessage, segmentKey, type EventCursor, type Pending } from '../lib/live';
import { NO_STORE, useLiveSelect, useTypewriter, type LiveReply, type LiveStore } from '../lib/useLive';
import { phoneMode } from '../lib/phone';
import { parseOpenKey } from '../lib/route';
import { AgentImages, ImageSessionContext, PreviewedContext, usePreviewed, UserMessageContent } from './MessageImages';
import { liveTableTail } from '../lib/streamTable';
import { Markdown } from './Markdown';
import { isLongUserText, LinkButtons } from './TranscriptBlocks';

/** One finished paragraph of a streaming reply: rendered once, never again. */
const StreamChunk = memo(function StreamChunk({ text }: { text: string }) {
  return <Markdown text={text} />;
});

/** The growing paragraph of a streaming reply: plain text, so no Markdown parse each frame. */
export function PlainTail({ text }: { text: string }) {
  // Finished heading lines are chunks of their own, so only the line being typed
  // can be one: show it as a heading now, not as raw `## …` until it ends.
  const cut = text.lastIndexOf('\n') + 1;
  const last = text.slice(cut);
  const level = ATX_HEADING.test(last) ? /^#+/.exec(last)![0].length : 0;
  const Heading = `h${level}` as 'h1';
  const before = level ? text.slice(0, Math.max(cut - 1, 0)) : text;
  return (
    <div className="md md-plain">
      {before.trim() && <p>{before}</p>}
      {level > 0 && <Heading>{last.slice(level).replace(/\s+#+\s*$/, '').trim()}</Heading>}
    </div>
  );
}

/**
 * The reply streaming in before the transcript has it, revealed evenly (see
 * `useTypewriter`). Finished paragraphs are separate memoized Markdown chunks; the
 * growing one uses plain text until it contains a table. The chunks flow as one `.md` so
 * the swap for the transcript's own block keeps the same layout.
 */
function LiveReplyView({ reply, interruptionRecorded }: { reply: LiveReply; interruptionRecorded: boolean }) {
  const { t } = useT();
  const { text, done: turnEnded, awaiting_record, cut, end_reason } = reply.snap;
  const finished = turnEnded || Boolean(awaiting_record);
  const shown = useTypewriter(text, finished, segmentKey(reply.snap));
  const split = useRef<StreamBlocks>(undefined);
  const visible = Math.min(shown.length, text.length);
  const { done, chunkStart } = useMemo(() => {
    const next = streamBlocks(text, split.current, visible);
    split.current = next;
    return next;
  }, [text, visible]);
  const tail = text.slice(chunkStart, visible);
  const typing = !finished || shown.length < text.length;
  const table = typing ? liveTableTail(text.slice(chunkStart), visible - chunkStart) : undefined;
  const authHelp = useContext(AuthHelpContext);
  const [previewed, onImageFailed] = usePreviewed(text, typing);
  if (finished && authHelp?.provider === 'claude' && isAuthFailure(text)) return <><AuthNotice raw={text.trim()} /><ResendLast /></>;
  // An open code fence streams as a code block (closed for now), not as plain text
  // that turns into a differently sized block when the fence ends.
  const fence = typing && table === undefined ? split.current?.fence : null;
  return (
    <>
      {/* Laid out like the transcript's own message (action row included), so the
          swap for the recorded block does not move anything. */}
      <div className="tx-msg tx-msg-live">
        <MaskedContent><div className={typing ? 'md tx-stream tx-typing' : 'md tx-stream'} aria-busy={typing}>
          <span className="sr-only">{t('tx.replying')}</span>
          <PreviewedContext.Provider value={previewed}>
          {done.map((c, i) => (
            <StreamChunk key={i} text={c} />
          ))}
          {tail.trim() && (typing && table === undefined && !fence
            ? <PlainTail key={`tail:${done.length}`} text={tail} />
            : <StreamChunk key={done.length} text={table ?? (fence ? `${tail}${tail.endsWith('\n') ? '' : '\n'}${fence}` : tail)} />)}
          </PreviewedContext.Provider>
          {cut && <small className="muted">{t('tx.cut')}</small>}
          {!typing && <AgentImages text={text} onFailed={onImageFailed} />}
        </div></MaskedContent>
        {!typing && <LinkButtons text={text} />}
        <div className="tx-acts" aria-hidden="true" />
      </div>
      {!typing && authHelp?.provider === 'claude' && isTurnFailure(text) && <ResendLast />}
      {end_reason === 'interrupted' && !interruptionRecorded && <p className="small muted">{t('tx.interrupted')}</p>}
    </>
  );
}

/** Sends the last message again; null where that is not possible now. */
export const ResendLastContext = createContext<(() => void) | null>(null);

/** Under a turn that ended on an error. */
export function ResendLast() {
  const { t } = useT();
  const resend = useContext(ResendLastContext);
  return resend && (
    <Button type="button" small variant="primary" className="tx-resend" onClick={resend}>
      <RotateCcw size={14} aria-hidden="true" />
      {t('act.resend')}
    </Button>
  );
}

/** A message shown the moment it was sent, until the transcript has it. */
function PendingBubble({ p, onRetry, onCopy, onDiscard }: { p: Pending; onRetry: (id: number) => void; onCopy: (id: number) => void; onDiscard: (id: number) => void }) {
  const { t } = useT();
  const again = resendable(p);
  const copies = p.state === 'unconfirmed' || Boolean(p.copy);
  // Clipped and spaced like the recorded bubble that replaces it.
  const long = isLongUserText(p.text);
  const [open, setOpen] = useState(false);
  const clipped = long && !open;
  return (
    <div className="tx-msg tx-msg-user">
      <MaskedContent><div className={`tx-user${clipped ? ' tx-user-clipped' : ''} tx-pending tx-pending-${p.state}`} data-pending-id={p.id}>
        <span className="sr-only">{t('ev.user')}: </span>
        <UserMessageContent text={p.text} recordText={p.recordText} />
        {long && (
          <button type="button" className="link-btn tx-user-more" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
            {open ? t('tx.showLess') : t('tx.showMore')}
          </button>
        )}
        {p.state === 'failed' || p.state === 'unconfirmed' ? (
          <span className="tx-pending-fail" role="alert">
            <span>▲ {p.state === 'unconfirmed' ? t('tx.unconfirmed') : t('tx.notSent', { msg: p.error ?? '' })}</span>
            {(again || !copies) && (
              <Button type="button" small variant="primary" title={p.state === 'unconfirmed' ? t('composer.queueRetryTip') : undefined} onClick={() => onRetry(p.id)}>
                <RotateCcw size={14} aria-hidden="true" />
                {t('act.resend')}
              </Button>
            )}
            {copies && (
              <button type="button" className="link-btn" onClick={() => onCopy(p.id)}>
                {t('tx.copyDraft')}
              </button>
            )}
            <button type="button" className="link-btn" onClick={() => onDiscard(p.id)}>
              {t('tx.discard')}
            </button>
          </span>
        ) : (
          p.state === 'sending' && <span className="sr-only">{t('tx.sending')}</span>
        )}
      </div></MaskedContent>
      <div className="tx-acts tx-acts-end" aria-hidden="true" />
    </div>
  );
}

/** File offsets are still the UI/paging keys, but agy can rewrite an older
 * step and move every following byte offset. Use provider positions for reply
 * correlation, just as the outbox does for acknowledging a send. */
function blockCursor(b: Block): EventCursor {
  const [offset, index] = b.key.split(':').map(Number);
  return { offset, index, step_index: b.step_index };
}

function cursorIndex(blocks: Block[], cursor?: EventCursor) {
  if (!cursor) return -1;
  if (cursor.step_index === undefined) {
    const key = `${cursor.offset}:${cursor.index}`;
    return blocks.findIndex(b => b.key === key);
  }
  return blocks.findIndex(b => b.step_index === cursor.step_index && blockCursor(b).index === cursor.index);
}

/** A cursor may refer to a tool result folded into another block, or a page
 * that has moved out of view. The next message still has a stable step index. */
function afterCursor(blocks: Block[], cursor?: EventCursor) {
  const exact = cursorIndex(blocks, cursor);
  if (exact >= 0) return exact + 1;
  if (cursor?.step_index === undefined) return -1;
  let hasSteps = false;
  for (let i = 0; i < blocks.length; i++) {
    const b = blocks[i];
    if (b.step_index === undefined) continue;
    hasSteps = true;
    if (after(blockCursor(b), cursor)) return i;
  }
  return hasSteps ? blocks.length : -1;
}

/** Resolve the prompt within the cursor captured for this reply, not the newest turn. */
function replyPromptIndex(reply: LiveReply, blocks: Block[], sentAfter: number) {
  const { snap, boundary } = reply;
  const prompt = cursorIndex(blocks, boundary.prompt);
  if (prompt >= 0 || !snap.user) return prompt;
  for (let i = blocks.length - 1; i >= Math.max(0, sentAfter); i--) {
    const b = blocks[i];
    if (b.kind === 'user' && sameMessage(b.text, snap.user.text)) return i;
  }
  return -1;
}

function replyWindow(reply: LiveReply, blocks: Block[]) {
  const sentAfter = afterCursor(blocks, reply.boundary.sentAfter);
  const prompt = replyPromptIndex(reply, blocks, sentAfter);
  const next = prompt >= 0 ? blocks.findIndex((b, i) => i > prompt && b.kind === 'user') : -1;
  return { sentAfter, prompt, until: next >= 0 ? next : blocks.length };
}

/** Keep the file cursor for this particular turn even after a newer prompt arrives. */
export function findReplyRecord(reply: LiveReply, blocks: Block[], pending: boolean, window = replyWindow(reply, blocks)) {
  const { snap, boundary } = reply;
  if (reply.recorded) {
    const saved = blocks.find(b => b.key === reply.recorded);
    // The page containing an already verified record may have been paged out.
    if (!saved || replyRecord(snap.text, [saved], false, { ...snap, clipped: phoneMode() })) return reply.recorded;
  }
  const { sentAfter, prompt, until } = window;
  // A snapshot already carrying text can arrive just after its record.
  const tail = cursorIndex(blocks, boundary.tail);
  // The file can already have advanced to the next user message when we
  // first see this reply. That newer tail cannot be this reply's start.
  const since = Math.max(sentAfter, prompt >= 0 ? prompt + 1 : -1,
    tail < until ? (tail >= 0 && boundary.exclusive ? tail + 1 : tail) : -1);
  // A prompt found after its captured send cursor is already on disk, even
  // if the asynchronous send has not yet left the optimistic outbox.
  return replyRecord(snap.text, blocks, pending && !(prompt >= 0 && sentAfter >= 0),
    // The phone does not fetch the full body of a long reply, so its record stays cut.
    { ...snap, since, until, previous: reply.previous, clipped: phoneMode() })?.key;
}

/**
 * An older provider message can be replayed as a new live segment. Match its
 * identity across prompt boundaries; without comparable IDs, only an exact
 * copy of the preceding turn's recorded answer is safe to hide provisionally.
 * A genuine new answer with identical text still appears in its own file record.
 */
export function findReplayRecord(reply: LiveReply, blocks: Block[]): string | undefined {
  const { snap, boundary } = reply;
  const want = normalize(snap.text);
  if (!want) return;
  if (snap.message_id) {
    for (const block of blocks) {
      if (block.kind !== 'say') continue;
      const id: string | undefined = snap.message_id.startsWith('step:') && block.step_index !== undefined
        ? `step:${block.step_index}` : block.message_id;
      if (id === snap.message_id && replyRecord(snap.text, [block], false, snap)) return block.key;
    }
  }
  if (!snap.user) return;
  const sentAfter = afterCursor(blocks, boundary.sentAfter);
  const prompt = replyPromptIndex(reply, blocks, sentAfter);
  // The send cursor is a lower bound for the NEW user record, not the
  // end of the preceding answer. That answer may have been shown live
  // when Send was pressed and reach the transcript only afterwards.
  // Stop before the next recorded user, not before those late records.
  const nextUser = sentAfter >= 0 ? blocks.findIndex((b, i) => i >= sentAfter && b.kind === 'user') : -1;
  const end = prompt >= 0 ? prompt : nextUser >= 0 ? nextUser : blocks.length;
  for (let i = end - 1; i >= 0; i--) {
    const b = blocks[i];
    if (b.kind === 'user') break;
    if (b.kind !== 'say' || b.truncated) continue;
    if (snap.turn_id && b.turn_id && snap.turn_id !== b.turn_id) continue;
    const id: string | undefined = snap.message_id?.startsWith('step:') && b.step_index !== undefined
      ? `step:${b.step_index}` : b.message_id;
    if (snap.message_id && id && snap.message_id !== id) continue;
    if (normalize(b.text) === want) return b.key;
  }
}

function messageTime(block: Block) {
  return (block.kind === 'user' || block.kind === 'say') && block.at ? Date.parse(block.at) : NaN;
}

/** Restart-time file cursors can already point at a much later turn. */
function recoveredPosition(reply: LiveReply, blocks: Block[]): { record?: string; before?: string } {
  const { snap, startedAt } = reply;
  let prompt = -1;
  let nearest = Infinity;
  for (const [i, block] of blocks.entries()) {
    if (block.kind !== 'user') continue;
    const time = messageTime(block);
    if (time > startedAt) continue;
    if (snap.user) {
      if (!sameMessage(block.text, snap.user.text)) continue;
      const distance = Number.isFinite(time) ? Math.abs(time - snap.user.at) : Infinity;
      if (distance > nearest) continue;
      nearest = distance;
    } else if (!Number.isFinite(time)) continue;
    prompt = i;
  }
  let digest: string | undefined;
  let before: string | undefined;
  let withinTurn = true;
  for (const [i, block] of blocks.entries()) {
    if (i > prompt && withinTurn) {
      if (block.kind === 'user') withinTurn = false;
      if (!before && (!withinTurn || messageTime(block) > startedAt)) before = block.key;
    }
    if (block.kind !== 'say') continue;
    const fileId = snap.message_id?.startsWith('step:') && block.step_index !== undefined
      ? `step:${block.step_index}` : block.message_id;
    if (snap.message_id && fileId && snap.message_id !== fileId) continue;
    if (snap.turn_id && block.turn_id && snap.turn_id !== block.turn_id) continue;
    const identified = Boolean(fileId && fileId === snap.message_id);
    if (!identified && (i <= prompt || !withinTurn)) continue;
    // A file can outgrow its checkpoint. Its preview proves the saved text is
    // present up to the last real character before the server's cut marker.
    if (identified && block.truncated && block.text.endsWith('\n…') && block.text.slice(0, -2).startsWith(snap.text)) {
      return { record: block.key };
    }
    if (block.truncated && block.body_hash) {
      digest ??= bytesToHex(sha256(snap.text));
      if (digest === block.body_hash) return { record: block.key };
    }
    if (replyRecord(snap.text, [block], false, snap)) return { record: block.key };
  }
  return { before };
}

/**
 * The end of the transcript that follows the live feed: messages being sent and the
 * reply streaming in. The only part that re-renders on each streamed delta; it tells
 * the transcript only whether a reply is on screen.
 */
export const LiveTail = memo(function LiveTail({
  children,
  feed,
  blocks,
  historyUnavailable,
  ready,
  pending,
  shownPending,
  changesOnly,
  onRetry,
  onCopy,
  onDiscard,
  onShowing,
  onWaiting,
}: {
  children: ReactElement[];
  historyUnavailable: boolean;
  feed: LiveStore | null;
  /** Every transcript block (not only the ones shown). */
  blocks: Block[];
  /** The transcript has been read since this view opened. */
  ready: boolean;
  /** All outstanding sends, including those already visible in the transcript. */
  pending: Pending[];
  /** Only the user bubbles that do not already have their own visible record. */
  shownPending: Pending[];
  changesOnly: boolean;
  onRetry: (id: number) => void;
  onCopy: (id: number) => void;
  onDiscard: (id: number) => void;
  onWaiting: (waiting: boolean) => void;
  onShowing: (showing: boolean) => void;
}) {
  const store = feed ?? NO_STORE;
  const replies = useSyncExternalStore(store.subscribe, store.replies, store.replies);
  // Cached blocks are already visible too. Suppress their duplicate live copy,
  // but only confirm/prune a reply once the transcript has actually synced.
  const positions = useMemo(() => replies.map(reply => {
    if (reply.snap.recovered_at !== undefined) return recoveredPosition(reply, blocks);
    const window = replyWindow(reply, blocks);
    const sending = pending.some(p => (p.state === 'sending' || p.state === 'sent') && p.at <= reply.startedAt &&
      (!reply.snap.user || sameMessage(reply.snap.user.text, p.text) &&
        Math.abs(reply.snap.user.at - p.at) < REPLY_CORRELATION_MS));
    return {
      record: findReplyRecord(reply, blocks, sending, window) ?? findReplayRecord(reply, blocks),
      before: blocks[window.until]?.key,
    };
  }), [replies, blocks, pending]);
  useLayoutEffect(() => {
    if (!ready) return;
    for (const [i, { record }] of positions.entries()) {
      if (record !== replies[i].recorded) store.confirm(replies[i], record);
    }
  }, [store, positions, replies, ready]);
  const acknowledged = useRef('');
  useEffect(() => {
    if (!ready || phoneMode()) return;
    const latest = replies.at(-1);
    if (!latest?.snap.done || !positions.at(-1)?.record || !store.session) return;
    const { generation, version } = latest.snap;
    if (!generation) return;
    const receipt = `${store.session}:${generation}:${version}`;
    if (acknowledged.current === receipt) return;
    acknowledged.current = receipt;
    const [provider, id] = store.session.split(':');
    void api.acknowledgeReply(provider as BoardProvider, id, generation, version).catch(() => {
      if (acknowledged.current === receipt) acknowledged.current = '';
    });
  }, [store, replies, positions, ready]);
  const canPlaceRestored = ready || historyUnavailable;
  const visible = replies.filter((reply, i) => !positions[i].record && (reply.snap.recovered_at === undefined || canPlaceRestored));
  const interruptionRecords = useMemo(() => {
    const byTurn = new Map<string, string>();
    for (const block of blocks) if (block.kind === 'interrupted' && block.turn_id) byTurn.set(block.turn_id, block.key);
    return byTurn;
  }, [blocks]);
  const tail = [
    ...shownPending.filter(p => p.state !== 'unconfirmed' || canPlaceRestored).map(p => ({
      at: p.at,
      before: p.state === 'unconfirmed' ? blocks.find(b => messageTime(b) > p.at)?.key : undefined,
      node: <PendingBubble key={`pending:${p.id}`} p={p} onRetry={onRetry} onCopy={onCopy} onDiscard={onDiscard} />,
    })),
    ...replies.flatMap((reply, i) => {
      if (positions[i].record || reply.snap.recovered_at !== undefined && !canPlaceRestored) return [];
      const interruption = reply.snap.turn_id ? interruptionRecords.get(reply.snap.turn_id) : undefined;
      return [{
        at: reply.startedAt, before: interruption ?? positions[i].before,
        node: <LiveReplyView key={`reply:${segmentKey(reply.snap)}`} reply={reply} interruptionRecorded={Boolean(interruption)} />,
      }];
    }),
  ].sort((a, b) => a.at - b.at);
  const showing = !changesOnly && visible.length > 0;
  const turnDone = useLiveSelect(store, snap => snap?.done === true);
  const waiting = turnDone && visible.some(reply => reply.snap.done && reply.snap.end_reason !== 'interrupted');
  useLayoutEffect(() => onWaiting(waiting), [waiting, onWaiting]);
  useLayoutEffect(() => onShowing(showing), [showing, onShowing]);
  // A matching record can replace the live bubble before the last delta arrives.
  const latest = replies.at(-1)?.snap;
  const streaming = latest?.done || latest?.awaiting_record ? undefined : positions.at(-1)?.record;
  const session = useMemo(() => parseOpenKey(store.session), [store.session]);
  const images = useMemo(() => ({ session, streaming }), [session, streaming]);
  const render = (rows: ReactElement[]) => <ImageSessionContext.Provider value={images}>{rows}</ImageSessionContext.Provider>;
  if (changesOnly || !tail.length) return render(children);
  if (!tail.some(item => item.before)) return render([...children, ...tail.map(item => item.node)]);
  const ordered: ReactElement[] = [];
  for (const row of children) {
    for (const item of tail) if (item.before === row.key) ordered.push(item.node);
    ordered.push(row);
  }
  for (const item of tail) if (!item.before) ordered.push(item.node);
  return render(ordered);
});
