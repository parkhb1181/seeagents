import { MaskedContent } from './MaskedContent';
import { RewindAction } from './RewindDialog';
import type { RewindTarget } from '../lib/checkpoints';
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { ArrowDown, Bookmark, GitFork, X, ChevronDown, ChevronRight, ExternalLink, Globe, Monitor, Pencil, RotateCcw } from 'lucide-react';
import { phoneMode } from '../lib/phone';
import { api, ApiError, forgetRemembered } from '../api';
import { useT } from '../i18n';
import { buildBlocksIncremental, earlierCursor, fillEventGap, firstLine, mergeEvents, sameBlock, streamBlocks, type StreamBlocks, type Block, type CommandItem } from '../lib/blocks';
import { caughtUp, sinceIndex, type LiveSnapshot, type Pending } from '../lib/live';
import { useLiveReply, useLiveSelect, useTypewriter, type LiveReply, type LiveStore } from '../lib/useLive';
import { findLinks } from '../lib/links';
import { eventsInterval, usePoll } from '../lib/poll';
import type { ChatEvent, PaneRef } from '../types';
import { dateFormat } from '../lib/format';
import { Lru, structuralShare } from '../lib/share';
import { useClock, useSettings } from '../state/app';
import { CopyButton, RichText, Skeleton } from './ui';

// Workspace itself is lazy-loaded. Load its renderer with it so a visible message
// never jumps from raw source text to a differently sized Markdown document.
import { Markdown } from './Markdown';

type OlderState = 'idle' | 'loading' | 'error';

export interface SessionEventsState {
  events: ChatEvent[];
  hasOlder: boolean;
  older: OlderState;
  loading: boolean;
  error: Error | null;
  partial: boolean;
  activeRun: boolean;
  /** The newest page has been read at least once since this view opened (not only a cached copy). */
  synced: boolean;
  loadEarlier: () => void;
  refresh: () => void;
}

/** The last events of recently viewed sessions: switching back paints at once, then refreshes. */
interface CachedEvents {
  events: ChatEvent[];
  cursor?: number;
  activeRun: boolean;
  partial: boolean;
}
const eventsCache = new Lru<string, CachedEvents>(8);
/** `privacy.redactSecrets` the cached copies were read under. */
let cachedUnder: boolean | null = null;

/** Copies read under the other redaction setting must never be shown again. */
function syncRedaction(redact: boolean): void {
  if (cachedUnder === redact) return;
  if (cachedUnder !== null) {
    eventsCache.clear();
    forgetRemembered();
  }
  cachedUnder = redact;
}
const prefetching = new Set<string>();

/** Read a session's newest events ahead of opening it (sidebar hover), unless already cached. */
export function prefetchSessionEvents(ref: PaneRef): void {
  const key = `${ref.provider}:${ref.id}`;
  // A phone's relay counts requests: no speculative reads there.
  if (eventsCache.has(key) || prefetching.has(key) || phoneMode()) return;
  prefetching.add(key);
  // Read under one redaction setting: an answer that comes back after it changed is dropped.
  const under = cachedUnder;
  api
    .getSessionEvents(ref.provider, ref.id)
    .then(
      (page) => {
        if (under !== null && cachedUnder === under && !eventsCache.has(key) && (page.events.length > 0 || earlierCursor(page) !== undefined)) {
          eventsCache.set(key, { events: page.events, cursor: earlierCursor(page), activeRun: Boolean(page.active_run), partial: Boolean(page.partial) });
        }
      },
      () => {},
    )
    .finally(() => prefetching.delete(key));
}

/** Newest page polled (fast for the focused pane), older pages fetched on demand and merged in. */
export function useSessionEvents(ref: PaneRef, fast: boolean, enabled: boolean, running = false, stopOnMissing = false): SessionEventsState {
  const { provider, id } = ref;
  const key = `${provider}:${id}`;
  // What the server applies, not the optimistic switch: right after turning redaction
  // on, pages read before the server has it are still raw and must not be kept as redacted.
  const { settings, redactApplied } = useSettings();
  const redact = redactApplied ?? settings.privacy.redactSecrets;
  syncRedaction(redact);
  const cached = useMemo(() => eventsCache.get(key), [key, redact]);
  const interval = eventsInterval(fast, running, phoneMode());
  const [events, setEvents] = useState<ChatEvent[]>(() => cached?.events ?? []);
  const [cursor, setCursor] = useState(() => cached?.cursor);
  const hasOlder = cursor !== undefined;
  const cursorRef = useRef(cursor);
  cursorRef.current = cursor;
  const paging = useRef(false);
  const readGeneration = useRef(0);
  const [older, setOlder] = useState<OlderState>('idle');
  // Turning redaction on (or off) drops what was read under the old rule, older pages too.
  const [readUnder, setReadUnder] = useState(redact);
  if (readUnder !== redact) {
    setReadUnder(redact);
    setEvents([]);
    setCursor(undefined);
    readGeneration.current++;
    paging.current = false;
    setOlder('idle');
  }
  const eventsRef = useRef(events);
  eventsRef.current = events;
  const [missing, setMissing] = useState(false);
  const poll = usePoll(async (signal) => {
    const read = (before?: number) => api.getSessionEvents(provider, id, before, signal);
    const newest = await read();
    return fillEventGap(newest, eventsRef.current.at(-1)?.offset, read);
  }, interval, {
    key: `${key}|${redact}`,
    enabled: enabled && !(stopOnMissing && missing),
    // A hidden window only keeps a slow heartbeat.
    hiddenFloor: 60_000,
  });

  useEffect(() => {
    if (!stopOnMissing) setMissing(false);
    else if (poll.error instanceof ApiError && poll.error.status === 404) setMissing(true);
  }, [poll.error, stopOnMissing]);
  const newestApplied = useRef<typeof poll.data>(undefined);
  useEffect(() => {
    const page = poll.data;
    if (!page || newestApplied.current === page) return;
    newestApplied.current = page;
    const prior = eventsRef.current;
    const last = prior.at(-1);
    // An empty newest scan can still have older pages. Do not discard a
    // window obtained through that cursor on subsequent identical polls.
    if (page.events.length === 0 && page.has_older && (last || cursorRef.current !== undefined)) return;
    if (!last || !page.has_older || page.events[0]?.offset > last.offset) {
      // The start was reached, or a gap still remains. Page from the oldest
      // contiguous event so the user can always reach the intervening history.
      setEvents(prev => structuralShare(prev, page.events));
      setCursor(earlierCursor(page));
    } else {
      setEvents((prev) => mergeEvents(prev, page.events));
    }
  }, [poll.data]);

  const loadEarlier = useCallback(() => {
    const before = cursorRef.current;
    if (before === undefined || paging.current) return;
    const generation = readGeneration.current;
    paging.current = true;
    setOlder('loading');
    api.getSessionEvents(provider, id, before).then(
      (page) => {
        if (generation !== readGeneration.current) return;
        paging.current = false;
        if (cursorRef.current !== before) {
          setOlder('idle');
          return;
        }
        const next = earlierCursor(page);
        if (next !== undefined && next >= before) {
          setOlder('error');
          return;
        }
        setEvents((prev) => mergeEvents(page.events, prev));
        setCursor(next);
        setOlder('idle');
      },
      () => {
        if (generation !== readGeneration.current) return;
        paging.current = false;
        setOlder('error');
      },
    );
  }, [provider, id]);

  const partial = poll.data ? Boolean(poll.data.partial) : Boolean(cached?.partial);
  const activeRun = poll.data ? Boolean(poll.data.active_run) : Boolean(cached?.activeRun);
  useEffect(() => {
    if (events.length > 0 || hasOlder) {
      // Reopening a very long chat starts with its latest pages, not thousands
      // of synchronously parsed Markdown blocks. Never split a source record.
      let start = partial ? 0 : Math.max(0, events.length - 800);
      while (start > 0 && events[start - 1].offset === events[start].offset) start--;
      eventsCache.set(key, {
        events: start ? events.slice(start) : events,
        cursor: start ? events[start].offset : cursor,
        activeRun, partial,
      });
    } else if (poll.data) eventsCache.delete(key);
  }, [key, events, hasOlder, cursor, activeRun, partial, poll.data]);

  const synced = poll.data !== undefined;
  return useMemo(
    () => ({
      events,
      hasOlder,
      older,
      loading: poll.loading,
      error: poll.error,
      partial,
      activeRun,
      synced,
      loadEarlier,
      refresh: poll.refresh,
    }),
    [events, hasOlder, older, poll.loading, poll.error, partial, activeRun, synced, loadEarlier, poll.refresh],
  );
}

/** One command in an expanded group: status shape, first line, and the full command and output on demand. */
function CommandRow({ item }: { item: CommandItem }) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const shape = item.result === null ? '…' : item.failed ? '▲' : '✓';
  const state = item.result === null ? t('tx.cmdRunning') : item.failed ? t('status.failed') : t('tx.cmdOk');
  return (
    <li className={item.failed ? 'ev-failed' : undefined}>
      <div className="tx-cmd-line">
        <button type="button" className="tx-cmd-toggle" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
          {open ? <ChevronDown size={12} aria-hidden="true" /> : <ChevronRight size={12} aria-hidden="true" />}
          <span className="tx-cmd-shape" aria-hidden="true">
            {shape}
          </span>
          <span className="sr-only">{state}: </span>
          <span className="cmd">
            $ <RichText text={firstLine(item.cmd, 400)} />
          </span>
          {item.result !== null && !open && (
            <span className="res">
              {' '}
              → <RichText text={firstLine(item.result, 200) || t('tx.noOutput')} />
            </span>
          )}
        </button>
        <CopyButton text={item.cmd} label={t('act.copyCommand')} />
      </div>
      {open && (
        <div className="tx-cmd-detail">
          {item.cmd.includes('\n') && (
            <pre className="tx-cmd-out">
              <RichText text={item.cmd} />
            </pre>
          )}
          {item.result !== null ? (
            <>
              <pre className="tx-cmd-out">
                <RichText text={item.result || t('tx.noOutput')} />
              </pre>
              {item.result && (
                <span className="tx-cmd-acts">
                  <CopyButton text={item.result} label={t('act.copyOutput')} />
                </span>
              )}
            </>
          ) : (
            <p className="muted small">{t('tx.cmdRunning')}</p>
          )}
        </div>
      )}
    </li>
  );
}

const CommandGroup = memo(function CommandGroup({ block }: { block: Extract<Block, { kind: 'commands' }> }) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const failed = block.items.some((i) => i.failed);
  return (
    <div className="tx-cmds">
      <button type="button" className="tx-cmds-toggle" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        {t('tx.ranCommands', { n: block.items.length })}
        {failed && <span className="st-failed"> ▲ {t('status.failed')}</span>} <span aria-hidden="true">{open ? '⌄' : '›'}</span>
      </button>
      {open && (
        <MaskedContent><ul className="tx-cmd-list">
          {block.items.map((item) => (
            <CommandRow key={item.key} item={item} />
          ))}
        </ul></MaskedContent>
      )}
    </div>
  );
});

const FULL_DATE: Intl.DateTimeFormatOptions = { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric' };

/** Copy, time and (for the last prompt) edit / send again: shown under a message on hover or focus. */
function MsgActions({ text, at, children, end }: { text: string; at?: string; children?: ReactNode; end?: boolean }) {
  const { t, lang } = useT();
  const clock = useClock();
  const time = at ? Date.parse(at) : NaN;
  return (
    <div className={`tx-acts${end ? ' tx-acts-end' : ''}`}>
      <CopyButton text={text} label={t('act.copyMessage')} />
      {children}
      {Number.isFinite(time) && (
        <time className="tx-time" dateTime={at} title={dateFormat(lang, FULL_DATE).format(time)}>
          {dateFormat(lang, { hour: 'numeric', minute: '2-digit', hour12: clock === '12h' }).format(time)}
        </time>
      )}
    </div>
  );
}

/** Long prompts (pasted specs, scheduled-task instructions) are clipped to this many lines until expanded. */
const USER_CLIP_LINES = 12;
const USER_CLIP_CHARS = 1200;

/** What a user message can do from its action row (only the last prompt gets these). */
export interface PromptActions {
  onEdit: (text: string) => void;
  onResend: (text: string) => void;
}

function UserBubble({ text, at, actions, editOnly, rewind, chapter, messageKey }: { text: string; at?: string; actions?: PromptActions; editOnly?: boolean; rewind?: () => void; chapter?: ReactNode; messageKey?: string }) {
  const { t } = useT();
  const long = text.length > USER_CLIP_CHARS || text.split('\n').length > USER_CLIP_LINES;
  const [open, setOpen] = useState(false);
  const clipped = long && !open;
  return (
    <div className="tx-msg tx-msg-user" tabIndex={-1} data-message-key={messageKey}>
      <MaskedContent><div className={clipped ? 'tx-user tx-user-clipped' : 'tx-user'}>
        <span className="sr-only">{t('ev.user')}: </span>
        <RichText text={text} />
        {long && (
          <button type="button" className="link-btn tx-user-more" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
            {open ? t('tx.showLess') : t('tx.showMore')}
          </button>
        )}
      </div></MaskedContent>
      <MsgActions text={text} at={at} end>
        {rewind && <RewindAction onClick={rewind} />}
        {chapter}
        {actions && (
          <>
            <button type="button" className="icon-btn icon-sm" aria-label={t('act.edit')} title={t('act.edit')} onClick={() => actions.onEdit(text)}>
              <Pencil size={14} aria-hidden="true" />
            </button>
            {!editOnly && (
              <button type="button" className="icon-btn icon-sm" aria-label={t('act.resend')} title={t('act.resend')} onClick={() => actions.onResend(text)}>
                <RotateCcw size={14} aria-hidden="true" />
              </button>
            )}
          </>
        )}
      </MsgActions>
    </div>
  );
}

/** Keep the meaningful tail of a long path: `…/repo/src/file.rs`. */
export function shortPath(path: string, keep = 3): string {
  const parts = path.split(/[\\/]+/).filter(Boolean);
  return parts.length <= keep ? path : `…/${parts.slice(-keep).join('/')}`;
}

/** "Open" buttons for web addresses in an agent's message (dev servers first-class). */
function LinkButtons({ text }: { text: string }) {
  const { t } = useT();
  const onPhone = phoneMode();
  // A phone cannot reach this computer's localhost.
  const links = useMemo(() => findLinks(text).filter((l) => !(onPhone && l.local)), [text, onPhone]);
  const [failed, setFailed] = useState<string | null>(null);
  if (links.length === 0) return null;
  const open = (url: string) => {
    setFailed(null);
    if (onPhone) {
      window.open(url, '_blank', 'noopener,noreferrer');
      return;
    }
    api.openUrl(url).catch(() => {
      // Plain browsers can still open it themselves.
      if (!window.open(url, '_blank', 'noopener,noreferrer')) setFailed(url);
    });
  };
  return (
    <div className="link-buttons">
      {links.map((l) => (
        <button key={l.url} type="button" className="link-card" title={l.url} onClick={() => open(l.url)}>
          {l.local ? <Monitor size={14} aria-hidden="true" /> : <Globe size={14} aria-hidden="true" />}
          <span className="link-card-label">{l.label}</span>
          <span className="link-card-open">
            {t('tx.openLink')}
            <ExternalLink size={12} aria-hidden="true" />
          </span>
        </button>
      ))}
      {failed && <span className="inline-error small">{t('tx.openLinkFailed')}</span>}
    </div>
  );
}

const BlockView = memo(function BlockView({ block, actions, rewind, fork, chapterName, onChapter }: { block: Block; actions?: PromptActions; rewind?: (target: RewindTarget) => void; fork?: (target: RewindTarget) => void; chapterName?: string | null; onChapter?: (key: string, name: string | null) => void }) {
  const { t } = useT();
  const chapterLabel = t(chapterName ? 'chapter.remove' : 'chapter.pin');
  const chapter = onChapter && (block.kind === 'user' || block.kind === 'say') && (
    <button type="button" className={`icon-btn icon-sm${chapterName ? ' chapter-pinned' : ''}`} aria-label={chapterLabel} title={chapterLabel}
      aria-pressed={Boolean(chapterName)} onClick={() => onChapter(block.key, chapterName ? null : firstLine(block.text))}>
      <Bookmark size={14} fill={chapterName ? 'currentColor' : 'none'} aria-hidden="true" />
    </button>
  );
  switch (block.kind) {
    case 'user':
      return <UserBubble chapter={chapter} messageKey={block.key} text={block.text} at={block.at} actions={actions} editOnly={block.editOnly} rewind={rewind && (() => rewind({ offset: Number(block.key.split(':')[0]), text: block.text, at: block.at, editOnly: block.editOnly }))} />;
    case 'say':
      return (
        <div className="tx-msg" tabIndex={-1} data-message-key={block.key}>
          <MaskedContent><Markdown text={block.text} /></MaskedContent>
          <LinkButtons text={block.text} />
          <MsgActions text={block.text} at={block.at}>
            {fork && <button type="button" className="icon-btn icon-sm" aria-label={t('chapter.fork')} title={t('chapter.fork')}
              onClick={() => fork({ offset: Number(block.key.split(':')[0]), text: block.text, at: block.at, after: true })}><GitFork size={14} aria-hidden="true" /></button>}
            {chapter}
          </MsgActions>
        </div>
      );
    case 'error':
      return (
        <p className="tx-error">
          <span aria-hidden="true">▲ </span>
          <span className="sr-only">{t('ev.error')}: </span>
          <RichText text={block.text} />
        </p>
      );
    case 'tool':
      return <p className="muted small tx-tool"><span className="sr-only">{t('ev.tool')}: </span><RichText text={block.text} /></p>;
    case 'commands':
      return <CommandGroup block={block} />;
    case 'files':
      return (
        <div className="tx-files">
          <span className="tx-files-head">{t('tx.filesChanged', { n: block.items.length })}</span>
          <ul>
            {block.items.map((f) => (
              <li key={f.name}>
                <span className="file-name" title={f.name}>
                  {shortPath(f.name)}
                </span>
                <span className="file-diff">
                  {f.added > 0 && <span className="add">+{f.added}</span>}
                  {f.removed > 0 && <span className="del">−{f.removed}</span>}
                </span>
              </li>
            ))}
          </ul>
        </div>
      );
    case 'delegated':
      return (
        <p className="tx-note">
          <span aria-hidden="true">⑂ </span>
          {t('tx.delegated', { n: block.count })}
        </p>
      );
  }
  // A transcript re-read builds new block objects: unchanged ones skip rendering.
}, (a, b) => sameBlock(a.block, b.block) && a.actions === b.actions && a.rewind === b.rewind && a.fork === b.fork && a.chapterName === b.chapterName && a.onChapter === b.onChapter);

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
const LiveTail = memo(function LiveTail({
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

const noop = () => {};
const NO_PENDING: Pending[] = [];

export const Transcript = memo(function Transcript({
  state,
  live,
  changesOnly,
  pending = NO_PENDING,
  feed = null,
  onRetry = noop,
  onDiscard = noop,
  prompt,
  rewind,
  onUndoRewind,
  fork,
  chapters,
  onChapter,
}: {
  state: SessionEventsState;
  /** Session is running: show the "following live" marker. */
  live: boolean;
  changesOnly: boolean;
  /** This session's sent messages the transcript does not show yet. */
  pending?: Pending[];
  /** The session's live feed (owned sessions): the reply streaming in. */
  feed?: LiveStore | null;
  onRetry?: (id: number) => void;
  onDiscard?: (id: number) => void;
  /** Edit / send again for the last prompt (absent where sending is not possible). */
  prompt?: PromptActions;
  rewind?: (target: RewindTarget) => void;
  onUndoRewind?: () => void;
  fork?: (target: RewindTarget) => void;
  chapters?: Record<string, string | null>;
  onChapter?: (key: string, name: string | null) => void;
}) {
  const { t } = useT();
  const box = useRef<HTMLDivElement>(null);
  const inner = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const anchor = useRef<{ height: number; top: number } | null>(null);
  const [unseen, setUnseen] = useState(0);
  const seenCount = useRef(0);
  const [following, setFollowing] = useState(true);
  const [showing, setShowing] = useState(false);

  const previousBlocks = useRef<{ events: ChatEvent[]; blocks: Block[] }>({ events: [], blocks: [] });
  const allBlocks = useMemo(() => {
    const blocks = buildBlocksIncremental(previousBlocks.current, state.events);
    previousBlocks.current = { events: state.events, blocks };
    return blocks;
  }, [state.events]);
  const blocks = useMemo(
    () => (changesOnly ? allBlocks.filter((b) => b.kind === 'files') : allBlocks),
    [allBlocks, changesOnly],
  );

  const toBottom = useCallback(() => {
    const el = box.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    stick.current = true;
    setUnseen(0);
    setFollowing(true);
  }, []);

  const pin = useCallback(() => {
    const el = box.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, []);

  // Keep the view pinned to the newest event unless the user scrolled up;
  // after "Load earlier" keep the same content under the cursor.
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    if (anchor.current) {
      el.scrollTop = el.scrollHeight - anchor.current.height + anchor.current.top;
      anchor.current = null;
    } else if (stick.current) {
      el.scrollTop = el.scrollHeight;
    } else if (blocks.length > seenCount.current) {
      // Count the blocks that arrived while scrolled up.
      const added = blocks.length - seenCount.current;
      setUnseen((n) => n + added);
    }
    seenCount.current = blocks.length;
  }, [blocks]);
  useLayoutEffect(pin, [pending.length, showing, pin]);

  // Growth of the content (a streaming reply, blocks drawn as they scroll into view)
  // re-pins once per frame, after layout, instead of measuring on every reveal step.
  useEffect(() => {
    const el = inner.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    let height = -1;
    const ro = new ResizeObserver((entries) => {
      const h = entries[entries.length - 1]?.contentRect.height ?? 0;
      if (h === height) return;
      height = h;
      if (!anchor.current) pin();
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [pin]);

  // The panes are hidden (display: none) while a library view is open, which drops
  // the scroll position: put it back when they are shown again.
  const lastTop = useRef(0);
  useEffect(() => {
    const el = box.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    let hidden = false;
    const ro = new ResizeObserver(() => {
      if (el.clientHeight === 0) {
        hidden = true;
        return;
      }
      if (!hidden) return;
      hidden = false;
      el.scrollTop = stick.current ? el.scrollHeight : lastTop.current;
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const onScroll = () => {
    const el = box.current;
    // Hidden: not a scroll by the user.
    if (!el || el.clientHeight === 0) return;
    lastTop.current = el.scrollTop;
    const near = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
    stick.current = near;
    setFollowing(near);
    if (near) setUnseen(0);
  };

  const loadEarlier = () => {
    const el = box.current;
    if (el) anchor.current = { height: el.scrollHeight, top: el.scrollTop };
    stick.current = false;
    state.loadEarlier();
  };

  const chapterToggle = useRef<HTMLButtonElement>(null);
  const [chapterOpen, setChapterOpen] = useState(false);
  const [editingChapter, setEditingChapter] = useState<string | null>(null);
  const [chapterDraft, setChapterDraft] = useState('');
  const [jump, setJump] = useState<string | null>(null);
  const [jumpFailed, setJumpFailed] = useState(false);
  const chapterEntries = Object.entries(chapters ?? {}).filter((entry): entry is [string, string] => Boolean(entry[1]))
    .sort(([a], [b]) => Number(a.split(':')[0]) - Number(b.split(':')[0]) || Number(a.split(':')[1]) - Number(b.split(':')[1]));
  useLayoutEffect(() => {
    if (!jump || changesOnly || !state.synced || state.loading) return;
    const el = box.current;
    const target = inner.current?.querySelector<HTMLElement>(`[data-message-key="${CSS.escape(jump)}"]`);
    if (target && el) {
      stick.current = false;
      setFollowing(false);
      target.focus({ preventScroll: true });
      target.scrollIntoView({ block: 'start' });
      setJump(null);
    } else if (state.older === 'error' || !state.hasOlder) {
      chapterToggle.current?.focus();
      setJumpFailed(true);
      setJump(null);
    } else if (state.older === 'idle') {
      stick.current = false;
      state.loadEarlier();
    }
  }, [jump, blocks, changesOnly, state.older, state.hasOlder, state.loadEarlier, state.synced, state.loading]);

  let lastUser = -1;
  if (pending.length === 0 && !showing) for (let i = blocks.length - 1; i >= 0 && lastUser < 0; i--) if (blocks[i].kind === 'user') lastUser = i;
  const empty = !state.loading && blocks.length === 0 && pending.length === 0 && !showing;
  return (
    <div className="tx-wrap tx-with-chapters">
      {!changesOnly && chapterEntries.length > 0 && <div className="chapter-bar">
        <button type="button" className="foot-pick chapter-toggle" ref={chapterToggle} aria-expanded={chapterOpen} onClick={() => setChapterOpen(v => !v)}>
          <Bookmark size={14} aria-hidden="true" /> {t('chapter.title')} ({chapterEntries.length}) <ChevronDown size={12} aria-hidden="true" />
        </button>
        {chapterOpen && <ul className="chapter-list">
          {chapterEntries.map(([key, name]) => <li key={key}>
            {editingChapter === key ? <form onSubmit={e => { e.preventDefault(); if (chapterDraft.trim()) onChapter?.(key, chapterDraft.trim()); setEditingChapter(null); }}>
              <input aria-label={t('chapter.rename')} value={chapterDraft} onChange={e => setChapterDraft(e.target.value)} autoFocus onKeyDown={e => { if (e.key === 'Escape') setEditingChapter(null); }} />
              <button type="submit" className="btn btn-small" disabled={!chapterDraft.trim()}>{t('common.save')}</button>
            </form> : <>
              <button type="button" className="chapter-link" title={name} onClick={() => { setChapterOpen(false); setJumpFailed(false); setJump(key); }}>{name}</button>
              <button type="button" className="icon-btn icon-sm" aria-label={`${t('chapter.rename')} · ${name}`} title={t('chapter.rename')} onClick={() => { setChapterDraft(name); setEditingChapter(key); }}><Pencil size={13} aria-hidden="true" /></button>
              <button type="button" className="icon-btn icon-sm" aria-label={`${t('chapter.remove')} · ${name}`} title={t('chapter.remove')} onClick={() => onChapter?.(key, null)}><X size={14} aria-hidden="true" /></button>
            </>}
          </li>)}
        </ul>}
      </div>}
      {jump && !changesOnly && <p className="small muted chapter-status" role="status">{t('common.loading')}</p>}
      {jumpFailed && !changesOnly && <p className="small inline-error chapter-status" role="alert">{t('chapter.missing')}</p>}
      <div ref={box} className="tx" onScroll={onScroll} tabIndex={0} role="log" aria-label={t('tx.label')} aria-live="off">
        <div ref={inner} className="tx-inner">
          {onUndoRewind && !changesOnly && <button className="link-btn small rewind-undo" onClick={onUndoRewind}>{t('rewind.undo')}</button>}
          {state.hasOlder && (
            <button type="button" className="btn btn-small tx-earlier" disabled={state.older === 'loading'} onClick={loadEarlier}>
              {state.older === 'loading' ? t('common.loading') : t('tx.loadEarlier')}
            </button>
          )}
          {state.older === 'error' && (
            <p className="inline-error" role="alert">
              {t('tx.earlierError')}
            </p>
          )}
          {state.partial && <p className="muted small">{t('tx.partial')}</p>}
          {state.loading && state.events.length === 0 && <Skeleton lines={5} />}
          {state.error && state.events.length === 0 && !state.loading && (
            <div className="inline-error" role="alert">
              {t('tx.error')}{' '}
              <button type="button" className="link-btn" onClick={state.refresh}>
                {t('common.retry')}
              </button>
            </div>
          )}
          {empty && !state.error && <p className="muted">{changesOnly ? t(state.hasOlder ? 'tx.noLoadedChanges' : 'tx.noChanges') : t('tx.empty')}</p>}
          {blocks.map((b, i) => (
            <BlockView key={b.key} block={b} actions={i === lastUser ? prompt : undefined} rewind={rewind} fork={fork} chapterName={chapters?.[b.key]} onChapter={onChapter} />
          ))}
          <LiveTail
            feed={feed}
            blocks={allBlocks}
            ready={state.synced}
            pending={pending}
            changesOnly={changesOnly}
            refresh={state.refresh}
            onRetry={onRetry}
            onDiscard={onDiscard}
            onShowing={setShowing}
          />
          {live && following && blocks.length > 0 && !changesOnly && (
            <span className="tx-live" role="status">
              <span className="typing" aria-hidden="true">
                <span />
                <span />
                <span />
              </span>
              <span className="sr-only">{t('tx.following')}</span>
            </span>
          )}
        </div>
      </div>
      {!following && blocks.length > 0 && (
        <button type="button" className="tx-new" onClick={toBottom}>
          <ArrowDown size={14} aria-hidden="true" />
          {unseen > 0 ? t('tx.newCount', { n: unseen }) : t('tx.toBottom')}
        </button>
      )}
    </div>
  );
});
