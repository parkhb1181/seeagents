import { MaskedContent } from './MaskedContent';
import { memo, useLayoutEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import { useT } from '../i18n';
import { streamBlocks, type StreamBlocks, type Block } from '../lib/blocks';
import { replyRecord, sameMessage, segmentKey, sinceIndex, type Pending } from '../lib/live';
import { NO_STORE, useTypewriter, type LiveReply, type LiveStore } from '../lib/useLive';
import { RichText } from './ui';
import { Markdown } from './Markdown';

/** One finished paragraph of a streaming reply: rendered once, never again. */
const StreamChunk = memo(function StreamChunk({ text }: { text: string }) {
  return <Markdown text={text} />;
});

/** The growing paragraph of a streaming reply: plain text, so no Markdown parse each frame. */
function PlainTail({ text }: { text: string }) {
  return (
    <div className="md md-plain">
      <p>{text}</p>
    </div>
  );
}

/**
 * The reply streaming in before the transcript has it, revealed evenly (see
 * `useTypewriter`). Finished paragraphs are separate memoized Markdown chunks; the
 * growing one is plain text until the reply ends. The chunks flow as one `.md` so
 * the swap for the transcript's own block keeps the same layout.
 */
function LiveReplyView({ reply }: { reply: LiveReply }) {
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
  return (
    <MaskedContent><div className={typing ? 'md tx-stream tx-typing' : 'md tx-stream'} aria-busy={typing}>
      <span className="sr-only">{t('tx.replying')}</span>
      {done.map((c, i) => (
        <StreamChunk key={i} text={c} />
      ))}
      {tail.trim() && (typing ? <PlainTail key={`tail:${done.length}`} text={tail} /> : <StreamChunk key={done.length} text={tail} />)}
      {cut && <small className="muted">{t('tx.cut')}</small>}
      {end_reason === 'interrupted' && <small className="muted">{t('tx.interrupted')}</small>}
    </div></MaskedContent>
  );
}

/** A message shown the moment it was sent, until the transcript has it. */
function PendingBubble({ p, onRetry, onDiscard }: { p: Pending; onRetry: (id: number) => void; onDiscard: (id: number) => void }) {
  const { t } = useT();
  return (
    <MaskedContent><div className={`tx-user tx-pending tx-pending-${p.state}`}>
      <span className="sr-only">{t('ev.user')}: </span>
      <RichText text={p.text} />
      {p.state === 'failed' ? (
        <span className="tx-pending-fail" role="alert">
          <span>▲ {t('tx.notSent', { msg: p.error ?? '' })}</span>
          <button type="button" className="link-btn" onClick={() => onRetry(p.id)}>
            {t('common.retry')}
          </button>
          <button type="button" className="link-btn" onClick={() => onDiscard(p.id)}>
            {t('tx.discard')}
          </button>
        </span>
      ) : (
        p.state === 'sending' && <span className="sr-only">{t('tx.sending')}</span>
      )}
    </div></MaskedContent>
  );
}

/** Keep the file cursor for this particular turn even after a newer prompt arrives. */
export function findReplyRecord(reply: LiveReply, blocks: Block[], pending: boolean) {
  const { snap, boundary } = reply;
  if (reply.recorded) {
    const saved = blocks.find(b => b.key === reply.recorded);
    // The page containing an already verified record may have been paged out.
    if (!saved || replyRecord(snap.text, [saved], false, snap)) return reply.recorded;
  }
  const sentAfter = sinceIndex(blocks, boundary.sentAfter);
  let prompt = blocks.findIndex(b => b.key === boundary.prompt);
  if (prompt < 0 && snap.user) {
    for (let i = blocks.length - 1; i >= Math.max(0, sentAfter); i--) {
      const block = blocks[i];
      if (block.kind === 'user' && sameMessage(block.text, snap.user.text)) { prompt = i; break; }
    }
  }
  let until = blocks.length;
  if (prompt >= 0) {
    const nextPrompt = blocks.findIndex((b, i) => i > prompt && b.kind === 'user');
    if (nextPrompt >= 0) until = nextPrompt;
  }
  // A snapshot already carrying text can arrive just after its record.
  const tail = blocks.findIndex(b => b.key === boundary.tail);
  const since = Math.max(sentAfter, tail >= 0 && boundary.exclusive ? tail + 1 : tail);
  return replyRecord(snap.text, blocks, pending, { ...snap, since, until, previous: reply.previous })?.key;
}

/**
 * The end of the transcript that follows the live feed: messages being sent and the
 * reply streaming in. The only part that re-renders on each streamed delta; it tells
 * the transcript only whether a reply is on screen.
 */
export const LiveTail = memo(function LiveTail({
  feed,
  blocks,
  ready,
  pending,
  changesOnly,
  onRetry,
  onDiscard,
  onShowing,
  onWaiting,
}: {
  feed: LiveStore | null;
  /** Every transcript block (not only the ones shown). */
  blocks: Block[];
  /** The transcript has been read since this view opened. */
  ready: boolean;
  pending: Pending[];
  changesOnly: boolean;
  onRetry: (id: number) => void;
  onDiscard: (id: number) => void;
  onWaiting: (waiting: boolean) => void;
  onShowing: (showing: boolean) => void;
}) {
  const store = feed ?? NO_STORE;
  const replies = useSyncExternalStore(store.subscribe, store.replies, store.replies);
  const matches = useMemo(() => replies.map(reply => (ready
    ? findReplyRecord(reply, blocks, pending.some(p => p.state !== 'failed' && p.at <= reply.startedAt))
    : reply.recorded)), [replies, ready, blocks, pending]);
  useLayoutEffect(() => {
    for (const [i, record] of matches.entries()) {
      if (record !== replies[i].recorded) store.confirm(replies[i], record);
    }
  }, [store, matches, replies]);
  const visible = replies.filter((_, i) => !matches[i]);
  const started = visible.at(-1)?.startedAt ?? Infinity;
  const before = pending.filter(p => p.at <= started);
  const after = pending.filter(p => p.at > started);
  const showing = !changesOnly && visible.length > 0;
  const waiting = visible.some(reply => (reply.snap.done || reply.snap.awaiting_record) && reply.snap.end_reason !== 'interrupted');
  useLayoutEffect(() => onWaiting(waiting), [waiting, onWaiting]);
  useLayoutEffect(() => onShowing(showing), [showing, onShowing]);
  return (
    <>
      {!changesOnly && before.map((p) => <PendingBubble key={p.id} p={p} onRetry={onRetry} onDiscard={onDiscard} />)}
      {!changesOnly && visible.map(reply => <LiveReplyView key={segmentKey(reply.snap)} reply={reply} />)}
      {!changesOnly && after.map((p) => <PendingBubble key={p.id} p={p} onRetry={onRetry} onDiscard={onDiscard} />)}
    </>
  );
});
