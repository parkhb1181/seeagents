import { Suspense, lazy, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { ArrowDown, ChevronDown, ChevronRight, ExternalLink, Globe, Monitor, Pencil, RotateCcw } from 'lucide-react';
import { phoneMode } from '../lib/phone';
import { api } from '../api';
import { useT } from '../i18n';
import { buildBlocks, firstLine, mergeEvents, sameBlock, type Block, type CommandItem } from '../lib/blocks';
import { caughtUp, splitStable, type Pending } from '../lib/live';
import { useTypewriter, type LiveReply } from '../lib/useLive';
import { findLinks } from '../lib/links';
import { usePoll } from '../lib/poll';
import type { ChatEvent, PaneRef } from '../types';
import { fmtTime } from '../lib/format';
import { useSettings } from '../state/app';
import { CopyButton, RichText, Skeleton } from './ui';

// The Markdown renderer is the heaviest dependency; load it on demand and show plain text meanwhile.
const Markdown = lazy(() => import('./Markdown').then((m) => ({ default: m.Markdown })));

type OlderState = 'idle' | 'loading' | 'error';

export interface SessionEventsState {
  events: ChatEvent[];
  hasOlder: boolean;
  older: OlderState;
  loading: boolean;
  error: Error | null;
  partial: boolean;
  activeRun: boolean;
  loadEarlier: () => void;
  refresh: () => void;
}

/** Newest page polled (fast for the focused pane), older pages fetched on demand and merged in. */
export function useSessionEvents(ref: PaneRef, fast: boolean, enabled: boolean, running = false): SessionEventsState {
  const { provider, id } = ref;
  // A phone goes through the relay (60 requests a minute): slower, live events fill in.
  const phone = phoneMode();
  // A running session in a pane without focus still follows closely; idle ones rest.
  const interval = phone ? (fast ? 4000 : 20_000) : fast ? 1000 : running ? 1500 : 4000;
  const poll = usePoll(() => api.getSessionEvents(provider, id), interval, {
    key: `${provider}:${id}`,
    enabled,
  });
  const [events, setEvents] = useState<ChatEvent[]>([]);
  const [hasOlder, setHasOlder] = useState(false);
  const [older, setOlder] = useState<OlderState>('idle');
  const first = useRef(true);
  const eventsRef = useRef(events);
  eventsRef.current = events;

  useEffect(() => {
    const page = poll.data;
    if (!page) return;
    setEvents((prev) => {
      const merged = mergeEvents(prev, page.events);
      const a = prev[prev.length - 1];
      const b = merged[merged.length - 1];
      const unchanged = prev.length === merged.length && a?.offset === b?.offset && a?.index === b?.index && a?.text === b?.text;
      return unchanged ? prev : merged;
    });
    if (first.current) {
      first.current = false;
      setHasOlder(page.has_older);
    }
  }, [poll.data]);

  const loadEarlier = useCallback(() => {
    const oldest = eventsRef.current[0];
    if (!oldest) return;
    setOlder('loading');
    api.getSessionEvents(provider, id, oldest.offset).then(
      (page) => {
        setEvents((prev) => mergeEvents(page.events, prev));
        setHasOlder(page.has_older && page.events.length > 0);
        setOlder('idle');
      },
      () => setOlder('error'),
    );
  }, [provider, id]);

  return {
    events,
    hasOlder,
    older,
    loading: poll.loading,
    error: poll.error,
    partial: Boolean(poll.data?.partial),
    activeRun: Boolean(poll.data?.active_run),
    loadEarlier,
    refresh: poll.refresh,
  };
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
        <ul className="tx-cmd-list">
          {block.items.map((item) => (
            <CommandRow key={item.key} item={item} />
          ))}
        </ul>
      )}
    </div>
  );
});

/** Copy, time and (for the last prompt) edit / send again: shown under a message on hover or focus. */
function MsgActions({ text, at, children, end }: { text: string; at?: string; children?: ReactNode; end?: boolean }) {
  const { t, lang } = useT();
  const { settings } = useSettings();
  return (
    <div className={`tx-acts${end ? ' tx-acts-end' : ''}`}>
      <CopyButton text={text} label={t('act.copyMessage')} />
      {children}
      {at && (
        <time className="tx-time" dateTime={at} title={new Date(at).toLocaleString(lang)}>
          {fmtTime(at, lang, settings.clock)}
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

function UserBubble({ text, at, actions }: { text: string; at?: string; actions?: PromptActions }) {
  const { t } = useT();
  const long = text.length > USER_CLIP_CHARS || text.split('\n').length > USER_CLIP_LINES;
  const [open, setOpen] = useState(false);
  const clipped = long && !open;
  return (
    <div className="tx-msg tx-msg-user">
      <div className={clipped ? 'tx-user tx-user-clipped' : 'tx-user'}>
        <span className="sr-only">{t('ev.user')}: </span>
        <RichText text={text} />
        {long && (
          <button type="button" className="link-btn tx-user-more" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
            {open ? t('tx.showLess') : t('tx.showMore')}
          </button>
        )}
      </div>
      <MsgActions text={text} at={at} end>
        {actions && (
          <>
            <button type="button" className="icon-btn icon-sm" aria-label={t('act.edit')} title={t('act.edit')} onClick={() => actions.onEdit(text)}>
              <Pencil size={14} aria-hidden="true" />
            </button>
            <button type="button" className="icon-btn icon-sm" aria-label={t('act.resend')} title={t('act.resend')} onClick={() => actions.onResend(text)}>
              <RotateCcw size={14} aria-hidden="true" />
            </button>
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

const BlockView = memo(function BlockView({ block, actions }: { block: Block; actions?: PromptActions }) {
  const { t } = useT();
  switch (block.kind) {
    case 'user':
      return <UserBubble text={block.text} at={block.at} actions={actions} />;
    case 'say':
      return (
        <div className="tx-msg">
          <Suspense
            fallback={
              <div className="md md-plain">
                <RichText text={block.text} />
              </div>
            }
          >
            <Markdown text={block.text} />
            <LinkButtons text={block.text} />
          </Suspense>
          <MsgActions text={block.text} at={block.at} />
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
}, (a, b) => sameBlock(a.block, b.block) && a.actions === b.actions);

/** One finished paragraph of a streaming reply: rendered once, never again. */
const StreamChunk = memo(function StreamChunk({ text }: { text: string }) {
  return (
    <Suspense
      fallback={
        <div className="md md-plain">
          <RichText text={text} />
        </div>
      }
    >
      <Markdown text={text} />
    </Suspense>
  );
});

/**
 * The reply streaming in before the transcript has it, revealed evenly (see
 * `useTypewriter`). Finished paragraphs are separate memoized chunks, so only the
 * growing one re-renders each frame; the chunks flow as one `.md` so the swap for
 * the transcript's own block keeps the same layout.
 */
function LiveReplyView({ reply, onGrow }: { reply: LiveReply; onGrow: () => void }) {
  const { t } = useT();
  const shown = useTypewriter(reply.text, reply.finished, reply.segment);
  const { done, tail } = useMemo(() => splitStable(shown), [shown]);
  const typing = !reply.finished || shown.length < reply.text.length;
  useLayoutEffect(onGrow, [shown, onGrow]);
  return (
    <div className={typing ? 'md tx-stream tx-typing' : 'md tx-stream'} aria-busy={typing}>
      <span className="sr-only">{t('tx.replying')}</span>
      {done.map((c, i) => (
        <StreamChunk key={i} text={c} />
      ))}
      {tail.trim() && <StreamChunk key={done.length} text={tail} />}
    </div>
  );
}

/** A message shown the moment it was sent, until the transcript has it. */
function PendingBubble({ p, onRetry, onDiscard }: { p: Pending; onRetry: (id: number) => void; onDiscard: (id: number) => void }) {
  const { t } = useT();
  return (
    <div className={`tx-user tx-pending tx-pending-${p.state}`}>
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
    </div>
  );
}

export function Transcript({
  state,
  live,
  changesOnly,
  pending = [],
  reply = null,
  onRetry = () => {},
  onDiscard = () => {},
  prompt,
}: {
  state: SessionEventsState;
  /** Session is running: show the "following live" marker. */
  live: boolean;
  changesOnly: boolean;
  /** This session's sent messages the transcript does not show yet. */
  pending?: Pending[];
  /** The reply streaming in (owned sessions). */
  reply?: LiveReply | null;
  onRetry?: (id: number) => void;
  onDiscard?: (id: number) => void;
  /** Edit / send again for the last prompt (absent where sending is not possible). */
  prompt?: PromptActions;
}) {
  const { t } = useT();
  const box = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const anchor = useRef<{ height: number; top: number } | null>(null);
  const [unseen, setUnseen] = useState(0);
  const seenCount = useRef(0);
  const [following, setFollowing] = useState(true);

  const allBlocks = useMemo(() => buildBlocks(state.events), [state.events]);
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

  // Messages sent before the reply began go above it, later ones (queued) below.
  const before = reply ? pending.filter((p) => p.at <= reply.startedAt) : pending;
  const after = reply ? pending.filter((p) => p.at > reply.startedAt) : [];
  // Swapped for the transcript's block in the same render it appears, so the two
  // are never both on screen and the height does not dip in between.
  const showReply =
    reply && !changesOnly && !caughtUp(reply.text, allBlocks, before.some((p) => p.state !== 'failed')) ? reply : null;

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
  useLayoutEffect(pin, [pending.length, showReply === null, pin]);

  const onScroll = () => {
    const el = box.current;
    if (!el) return;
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

  let lastUser = -1;
  if (pending.length === 0 && !showReply) for (let i = blocks.length - 1; i >= 0 && lastUser < 0; i--) if (blocks[i].kind === 'user') lastUser = i;
  const empty = !state.loading && blocks.length === 0 && pending.length === 0 && !showReply;
  return (
    <div className="tx-wrap">
      <div ref={box} className="tx" onScroll={onScroll} tabIndex={0} role="log" aria-label={t('tx.label')} aria-live="off">
        {state.hasOlder && !changesOnly && (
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
        {empty && !state.error && <p className="muted">{changesOnly ? t('tx.noChanges') : t('tx.empty')}</p>}
        {blocks.map((b, i) => (
          <BlockView key={b.key} block={b} actions={i === lastUser ? prompt : undefined} />
        ))}
        {!changesOnly && before.map((p) => <PendingBubble key={p.id} p={p} onRetry={onRetry} onDiscard={onDiscard} />)}
        {showReply && <LiveReplyView key={`live:${showReply.segment}`} reply={showReply} onGrow={pin} />}
        {!changesOnly && after.map((p) => <PendingBubble key={p.id} p={p} onRetry={onRetry} onDiscard={onDiscard} />)}
        {live && following && blocks.length > 0 && !changesOnly && (
          <span className="tx-live">
            <span className="pulse" aria-hidden="true" />
            {t('tx.following')}
          </span>
        )}
      </div>
      {!following && blocks.length > 0 && (
        <button type="button" className="tx-new" onClick={toBottom}>
          <ArrowDown size={14} aria-hidden="true" />
          {unseen > 0 ? t('tx.newCount', { n: unseen }) : t('tx.toBottom')}
        </button>
      )}
    </div>
  );
}
