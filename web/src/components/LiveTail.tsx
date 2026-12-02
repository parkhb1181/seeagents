import { MaskedContent } from './MaskedContent';
import { memo, useLayoutEffect, useMemo, useRef } from 'react';
import { useT } from '../i18n';
import { streamBlocks, type StreamBlocks, type Block } from '../lib/blocks';
import { caughtUp, sinceIndex, type LiveSnapshot, type Pending } from '../lib/live';
import { useLiveReply, useLiveSelect, useTypewriter, type LiveReply, type LiveStore } from '../lib/useLive';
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
  const shown = useTypewriter(reply.text, reply.finished, reply.segment);
  const split = useRef<StreamBlocks>(undefined);
  const visible = Math.min(shown.length, reply.text.length);
  const { done, chunkStart } = useMemo(() => {
    const next = streamBlocks(reply.text, split.current, visible);
    split.current = next;
    return next;
  }, [reply.text, visible]);
  const tail = reply.text.slice(chunkStart, visible);
  const typing = !reply.finished || shown.length < reply.text.length;
  return (
    <MaskedContent><div className={typing ? 'md tx-stream tx-typing' : 'md tx-stream'} aria-busy={typing}>
      <span className="sr-only">{t('tx.replying')}</span>
      {done.map((c, i) => (
        <StreamChunk key={i} text={c} />
      ))}
      {tail.trim() && (typing ? <PlainTail key={`tail:${done.length}`} text={tail} /> : <StreamChunk key={done.length} text={tail} />)}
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

const wholeSnap = (s: LiveSnapshot | null) => s;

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
  refresh,
  onRetry,
  onDiscard,
  onShowing,
}: {
  feed: LiveStore | null;
  /** Every transcript block (not only the ones shown). */
  blocks: Block[];
  /** The transcript has been read since this view opened. */
  ready: boolean;
  pending: Pending[];
  changesOnly: boolean;
  refresh: () => void;
  onRetry: (id: number) => void;
  onDiscard: (id: number) => void;
  onShowing: (showing: boolean) => void;
}) {
  const snap = useLiveSelect(feed, wholeSnap);
  const reply = useLiveReply(snap, refresh);
  // Where each reply message began in the transcript, and the message before it.
  const mark = useRef<{ segment: number; after: string | null | undefined; previous: string } | null>(null);
  const seen = useRef<{ segment: number; text: string } | null>(null);
  if (reply && ready && mark.current?.segment !== reply.segment) {
    const previous = seen.current && seen.current.segment !== reply.segment ? seen.current.text : '';
    // Already over when first seen: the transcript may hold it, so it cannot be placed.
    const after = reply.finished ? undefined : blocks.length > 0 ? blocks[blocks.length - 1].key : null;
    mark.current = { segment: reply.segment, after, previous };
  }
  if (reply) seen.current = { segment: reply.segment, text: reply.text };
  const m = mark.current && reply && mark.current.segment === reply.segment ? mark.current : null;
  // Before the first read, cached blocks may be stale: none of them can be this reply.
  const since = !ready ? Number.POSITIVE_INFINITY : sinceIndex(blocks, m ? m.after : undefined);

  // Messages sent before the reply began go above it, later ones (queued) below.
  const before = reply ? pending.filter((p) => p.at <= reply.startedAt) : pending;
  const after = reply ? pending.filter((p) => p.at > reply.startedAt) : [];
  // Swapped for the transcript's block in the same render it appears, so the two
  // are never both on screen and the height does not dip in between.
  const showReply =
    reply && !changesOnly && !caughtUp(reply.text, blocks, before.some((p) => p.state !== 'failed'), { since, previous: m?.previous })
      ? reply
      : null;
  const showing = showReply !== null;
  useLayoutEffect(() => onShowing(showing), [showing, onShowing]);
  return (
    <>
      {!changesOnly && before.map((p) => <PendingBubble key={p.id} p={p} onRetry={onRetry} onDiscard={onDiscard} />)}
      {showReply && <LiveReplyView key={`live:${showReply.segment}`} reply={showReply} />}
      {!changesOnly && after.map((p) => <PendingBubble key={p.id} p={p} onRetry={onRetry} onDiscard={onDiscard} />)}
    </>
  );
});
