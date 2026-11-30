import { Suspense, lazy, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ArrowDown, ExternalLink, Globe, Monitor } from 'lucide-react';
import { phoneMode } from '../lib/phone';
import { api } from '../api';
import { useT } from '../i18n';
import { buildBlocks, firstLine, mergeEvents, type Block } from '../lib/blocks';
import { findLinks } from '../lib/links';
import { usePoll } from '../lib/poll';
import type { ChatEvent, PaneRef } from '../types';
import { RichText, Skeleton } from './ui';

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
export function useSessionEvents(ref: PaneRef, fast: boolean, enabled: boolean): SessionEventsState {
  const { provider, id } = ref;
  // A phone goes through the relay (60 requests a minute): slower, live events fill in.
  const phone = phoneMode();
  const poll = usePoll(() => api.getSessionEvents(provider, id), fast ? (phone ? 4000 : 1000) : phone ? 20_000 : 4000, {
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
            <li key={item.key} className={item.failed ? 'ev-failed' : undefined}>
              <span className="cmd">
                $ <RichText text={firstLine(item.cmd, 400)} />
              </span>
              {item.result !== null && (
                <span className="res">
                  {' '}
                  → {item.failed && '▲ '}
                  <RichText text={firstLine(item.result, 200) || t('tx.noOutput')} />
                </span>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
});

/** Long prompts (pasted specs, scheduled-task instructions) are clipped to this many lines until expanded. */
const USER_CLIP_LINES = 12;
const USER_CLIP_CHARS = 1200;

function UserBubble({ text }: { text: string }) {
  const { t } = useT();
  const long = text.length > USER_CLIP_CHARS || text.split('\n').length > USER_CLIP_LINES;
  const [open, setOpen] = useState(false);
  const clipped = long && !open;
  return (
    <div className={clipped ? 'tx-user tx-user-clipped' : 'tx-user'}>
      <span className="sr-only">{t('ev.user')}: </span>
      <RichText text={text} />
      {long && (
        <button type="button" className="link-btn tx-user-more" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
          {open ? t('tx.showLess') : t('tx.showMore')}
        </button>
      )}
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

const BlockView = memo(function BlockView({ block }: { block: Block }) {
  const { t } = useT();
  switch (block.kind) {
    case 'user':
      return <UserBubble text={block.text} />;
    case 'say':
      return (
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
});

export function Transcript({
  state,
  live,
  changesOnly,
}: {
  state: SessionEventsState;
  /** Session is running: show the "following live" marker. */
  live: boolean;
  changesOnly: boolean;
}) {
  const { t } = useT();
  const box = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const anchor = useRef<{ height: number; top: number } | null>(null);
  const [unseen, setUnseen] = useState(false);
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
    setUnseen(false);
    setFollowing(true);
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
    } else if (blocks.length > 0) {
      setUnseen(true);
    }
  }, [blocks]);

  const onScroll = () => {
    const el = box.current;
    if (!el) return;
    const near = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
    stick.current = near;
    setFollowing(near);
    if (near) setUnseen(false);
  };

  const loadEarlier = () => {
    const el = box.current;
    if (el) anchor.current = { height: el.scrollHeight, top: el.scrollTop };
    stick.current = false;
    state.loadEarlier();
  };

  const empty = !state.loading && blocks.length === 0;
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
        {blocks.map((b) => (
          <BlockView key={b.key} block={b} />
        ))}
        {live && following && blocks.length > 0 && !changesOnly && (
          <span className="tx-live">
            <span className="pulse" aria-hidden="true" />
            {t('tx.following')}
          </span>
        )}
      </div>
      {unseen && !following && (
        <button type="button" className="tx-new" onClick={toBottom}>
          <ArrowDown size={14} aria-hidden="true" />
          {t('tx.newActivity')}
        </button>
      )}
    </div>
  );
}
