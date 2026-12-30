import { InlineError, LoadingMessage, Button, IconButton } from './common';
import type { RewindTarget } from '../lib/checkpoints';
import { createContext, Fragment, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { ArrowDown, Bookmark, X, ChevronDown, Pencil } from 'lucide-react';
import { useT, type TKey } from '../i18n';
import { commandKind } from '../lib/commandSummary';
import { buildBlocksIncremental, firstLine, type Block } from '../lib/blocks';
import { foldPlans, shownPlans } from '../lib/plan';
import { fmtDuration } from '../lib/format';
import { projectPending, type Pending } from '../lib/live';
import { NO_STORE, useLiveSelect, type LiveStore } from '../lib/useLive';
import { ApiError } from '../api';
import { phoneMode } from '../lib/phone';
import { isTextField } from '../lib/textField';
import type { ChatEvent, ProviderKind } from '../types';
import { RichText, Skeleton } from './ui';
import { MaskedContent } from './MaskedContent';
import { bookmarkedBlock } from '../lib/chapterKey';
import type { RecapTarget } from '../lib/returnSummary';
import { RecapTargetContext, OpenActivities, OpenActivitiesContext, ActivityGroup, transcriptRows, BlockView, TranscriptProviderContext, type PromptActions } from './TranscriptBlocks';
import type { SessionEventsState } from './sessionEvents';
import { LiveTail, ResendLast, ResendLastContext } from './LiveTail';
import { isTurnFailure } from '../lib/authFailure';
import { PlanBox } from './PlanSteps';
import { followsScroll, nearBottom, readScrollGeometry, scrollLayoutChanged, scrollToEnd } from '../lib/transcriptScroll';
import { EarlierScrollAnchor, shouldLoadEarlier } from './transcriptScroll';
import './provider-transcript.css';

/** Scrolls to a message on the page: for the earlier parts shown above a session. */
export const ShowMessageContext = createContext<(message: HTMLElement) => void>(() => {});

const noop = () => {};
const NO_PENDING: Pending[] = [];

/** Only use unfinished work at the tail of the current transcript. */
function activityLabel(block: Block | undefined, event: ChatEvent | undefined, replying: boolean): TKey {
  if (block?.kind === 'web') {
    const active = block.items.slice().reverse().find(item => item.status === 'running');
    if (active) return active.kind === 'search' ? 'tx.activity.webSearch' : 'tx.activity.webFetch';
  }
  if (block?.kind === 'commands') {
    const active = block.items.slice().reverse().find(item => item.result === null);
    if (active) return `tx.activity.${commandKind(active.cmd)}`;
  }
  if (block?.kind === 'tool' && event?.kind === 'tool') return 'tx.activity.tool';
  return replying ? 'tx.replying' : 'tx.activity.thinking';
}

function WorkingLabel({ feed, events, children }: {
  feed: LiveStore | null; events: ChatEvent[]; children: string;
}) {
  const { t, lang } = useT();
  const tools = useLiveSelect(feed, snap => snap?.running && !snap.done ? snap.running_tools : undefined);
  const progress = tools?.flatMap(tool => {
    const detail = tool.message || (tool.elapsed_seconds != null && t('tx.toolElapsed', {
      time: fmtDuration(tool.elapsed_seconds, lang),
    }));
    if (!detail) return [];
    // The transcript can lag behind a start or beat the live feed to a result.
    let label = tool.name;
    for (let i = events.length - 1; i >= 0; i--) {
      const event = events[i];
      if (event.tool_use_id !== tool.item_id) continue;
      if (event.kind === 'result' || event.web && event.web.status !== 'running') return [];
      if (event.kind === 'command' || event.kind === 'tool') label = firstLine(event.text, 48) || label;
      break;
    }
    return <span key={tool.item_id} className="tx-tool-progress">
      <span><RichText text={label} /></span> · <span><RichText text={detail} /></span>
    </span>;
  });
  return progress?.length ? <MaskedContent><span className="tx-progress">{progress}</span></MaskedContent>
    : children ? <span>{children}</span> : null;
}

function ConnectionStatus({ feed, state, reconnect, waiting }: {
  feed: LiveStore | null; state: SessionEventsState; reconnect: () => void; waiting: boolean;
}) {
  const { t } = useT();
  const store = feed ?? NO_STORE;
  const connection = useSyncExternalStore(store.subscribe, store.connection, store.connection);
  const auth = connection === 'auth' || state.error instanceof ApiError && state.error.status === 401;
  const fileMissing = state.error instanceof ApiError && state.error.status === 404;
  const historyFailed = Boolean(state.error && !fileMissing && !auth);
  const lost = connection === 'disconnected';
  const outage = connection === 'disconnected' ? store.connectionSince() : undefined;
  const [elapsed, setElapsed] = useState(false);
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!lost) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [lost]);
  const lastReceived = store.lastReceivedAt();
  const sinceLastFrame = lastReceived === undefined ? undefined : Math.max(0, Math.floor((now - lastReceived) / 1000));
  const long = elapsed || outage !== undefined && Date.now() - outage >= 10_000;
  useEffect(() => {
    setElapsed(false);
    if (!lost && !waiting) return;
    const remaining = outage === undefined ? 10_000 : Math.max(0, outage + 10_000 - Date.now());
    const timer = setTimeout(() => setElapsed(true), remaining);
    return () => clearTimeout(timer);
  }, [lost, waiting, outage]);
  const message = auth ? (phoneMode() ? 'phoneApp.revoked' : 'tx.reauth') : lost ? 'tx.disconnected' : historyFailed ? 'tx.historyUnavailable' : waiting ? 'tx.awaitingRecord' :
    connection === 'connecting' ? 'tx.connecting' : null;
  // The body is laid out in the row on a computer; on a phone it floats over the
  // conversation when its buttons need more room than the row (see phone.css).
  return <div className="tx-connection"><div className="tx-connection-body">
    <span role="status" title={message ? t(message) : undefined}>{lost && !auth && sinceLastFrame !== undefined ? t('tx.recoveringSince', { n: sinceLastFrame }) : message ? t(message) : ''}</span>
    {(auth || long && lost) && <button type="button" className="link-btn" onClick={reconnect}>{t('tx.reconnect')}</button>}
    {(auth || historyFailed || long && (lost || waiting)) && <button type="button" className="link-btn" onClick={state.refresh}>{t('tx.reloadHistory')}</button>}
  </div></div>;
}

/** An element of this session, not of the earlier sessions the chat was handed over from. */
function ownElement(root: HTMLElement | null, selector: string): HTMLElement | undefined {
  return Array.from(root?.querySelectorAll<HTMLElement>(selector) ?? []).find(el => !el.closest('.tx-past-segment'));
}

export const Transcript = memo(function Transcript({
  state,
  live,
  changesOnly,
  reveal = null, history,
  jumpTo = null,
  onJumped = noop,
  pending: outbox = NO_PENDING,
  sendRevision = 0,
  feed = null,
  reconnect,
  onRetry = noop,
  onCopy = noop,
  onDiscard = noop,
  prompt,
  rewind,
  fork,
  chapters,
  onChapter,
  provider,
}: {
  state: SessionEventsState;
  /** Session is running: show the "following live" marker. */
  live: boolean;
  changesOnly: boolean;
  reveal?: RecapTarget | null;
  history?: React.ReactNode;
  /** The message to open at (its key), found by a search. One that is gone leaves the view as it is. */
  jumpTo?: string | null;
  /** It is shown, gone, or not wanted any more: the reader scrolled. */
  onJumped?: () => void;
  /** This session's sent messages the transcript does not show yet. */
  pending?: Pending[];
  /** A local send or retry explicitly returns the reader to the latest message. */
  sendRevision?: number;
  /** The session's live feed (owned sessions): the reply streaming in. */
  feed?: LiveStore | null;
  reconnect?: () => void;
  onRetry?: (id: number) => void;
  /** Put a message that did not go through into the composer. */
  onCopy?: (id: number) => void;
  onDiscard?: (id: number) => void;
  /** Edit / send again for the last prompt (absent where sending is not possible). */
  prompt?: PromptActions;
  rewind?: (target: RewindTarget) => void;
  fork?: (target: RewindTarget) => void;
  chapters?: Record<string, string | null>;
  onChapter?: (key: string, name: string | null) => void;
  /** Whose session this is: the transcript takes on that app's look. */
  provider?: ProviderKind;
}) {
  const { t, lang } = useT();
  const health = useLiveSelect(feed, snap => snap?.turn_health);
  const question = useLiveSelect(feed, snap => {
    const asks = snap?.approvals?.filter(a => a.questions?.length);
    if (!asks?.length) return null;
    return asks.some(a => a.tool !== 'request_user_input_async') ? 'blocking' : 'async';
  });
  const box = useRef<HTMLDivElement>(null);
  const inner = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const lastScroll = useRef<ReturnType<typeof readScrollGeometry> | null>(null);
  const [unseen, setUnseen] = useState(0);
  const seenLast = useRef<string | undefined>(undefined);
  const [following, setFollowing] = useState(true);
  const [showing, setShowing] = useState(false);
  const [waiting, setWaiting] = useState(false);
  // Replace the optimistic bubble atomically with its own recorded user
  // block, not a page that was fetched but has not been rendered yet.
  const { visible: pending } = useMemo(() => projectPending(outbox, state.events), [outbox, state.events]);
  // The outbox covers the gap before the live feed or board reports a running turn.
  const working = live || pending.some(p => p.state === 'sending' || p.state === 'sent');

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

  const rows = useMemo(() => changesOnly ? blocks : transcriptRows(blocks), [blocks, changesOnly]);
  const lastPlan = useLiveSelect(feed, snap => snap?.plan);
  const planTurn = useLiveSelect(feed, snap => snap?.turn_id);
  // A later turn that ran outside SeeAgents leaves the live list behind.
  const livePlan = useMemo(() => {
    const turn = working ? undefined : state.events.reduce<string | undefined>((id, e) => e.turn_id ?? id, undefined);
    return turn && planTurn && turn !== planTurn ? undefined : lastPlan;
  }, [lastPlan, planTurn, working, state.events]);
  const folded = useMemo(() => foldPlans(state.planMarks ?? [], state.events), [state.planMarks, state.events]);
  const plans = useMemo(() => shownPlans(folded, working, livePlan), [folded, working, livePlan]);
  const plansBefore = useMemo(() => new Map(plans.past.map(p => [p.before, p.plan])), [plans.past]);
  const [openActivities] = useState(() => new OpenActivities());

  const pin = useCallback(() => {
    const el = box.current;
    if (!el || !el.clientHeight || !stick.current) return;
    lastScroll.current = scrollToEnd(el);
  }, []);

  const recordScroll = useCallback(() => {
    const el = box.current;
    if (el?.clientHeight) lastScroll.current = readScrollGeometry(el);
  }, []);

  const toBottom = useCallback(() => {
    stick.current = true;
    pin();
    setUnseen(0);
    setFollowing(true);
  }, [pin]);

  // EarlierScrollAnchor handles prepends independently from live updates.
  useLayoutEffect(() => {
    if (stick.current) {
      pin();
    } else if (seenLast.current !== undefined) {
      // Only count appended blocks, not older history inserted above the view.
      const [offset, index] = seenLast.current.split(':').map(Number);
      const added = blocks.filter(b => {
        const [o, i] = b.key.split(':').map(Number);
        return o > offset || o === offset && i > index;
      }).length;
      if (added) setUnseen(n => n + added);
    }
    seenLast.current = blocks.at(-1)?.key;
  }, [blocks, pin]);
  useLayoutEffect(toBottom, [sendRevision, toBottom]);
  useLayoutEffect(pin, [pending.length, showing, working, plans.current, pin]);

  // Streaming and lazy history layout change the content size. Composer, split
  // panes and the phone keyboard can also change the viewport without changing
  // the content. Follow both, once per frame after layout.
  useLayoutEffect(() => {
    const el = box.current;
    const content = inner.current;
    if (!el || !content || typeof ResizeObserver === 'undefined') return;
    let hidden = false;
    const ro = new ResizeObserver(() => {
      if (el.clientHeight === 0) {
        hidden = true;
        return;
      }
      // A library view or another pane can temporarily hide the transcript.
      // Restore the reader's position on return, unless following the tail.
      if (hidden && !stick.current) el.scrollTop = lastScroll.current?.scrollTop ?? 0;
      hidden = false;
      pin();
      checkEarlierRef.current();
    });
    ro.observe(el);
    ro.observe(content);
    return () => ro.disconnect();
  }, [pin]);

  const onScroll = () => {
    const el = box.current;
    // Hidden: not a scroll by the user.
    if (!el || el.clientHeight === 0) return;
    const current = readScrollGeometry(el);
    const previous = lastScroll.current;
    const follow = followsScroll(current, previous, stick.current);
    lastScroll.current = current;
    stick.current = follow;
    setFollowing(follow);
    if (follow) {
      setUnseen(0);
      // Layout can dispatch a scroll event before the ResizeObserver runs.
      // The 48px tolerance is for deciding whether to follow, not how far
      // to scroll: even a single new action row must be brought fully into view.
      if (scrollLayoutChanged(current, previous) || !nearBottom(current)) pin();
    }
    checkEarlierRef.current();
  };

  const lastEarlier = useRef(0);
  const loadEarlier = useCallback(() => {
    if (!state.hasOlder || state.older === 'loading') return;
    lastEarlier.current = Date.now();
    // If the initial scan contained no visible blocks, finding the first
    // nonempty page is still opening the newest history. Keep its bottom pin.
    if (blocks.length > 0) {
      stick.current = false;
      setFollowing(false);
    }
    state.loadEarlier();
  }, [state.hasOlder, state.older, state.loadEarlier, blocks.length]);

  const chapterToggle = useRef<HTMLButtonElement>(null);
  const [chapterOpen, setChapterOpen] = useState(false);
  const [editingChapter, setEditingChapter] = useState<string | null>(null);
  const [chapterDraft, setChapterDraft] = useState('');
  const [jump, setJump] = useState<string | null>(null);
  const [jumpFailed, setJumpFailed] = useState(false);
  const wanted = jump ? bookmarkedBlock(jump, blocks) : jumpTo;
  const showMessage = useCallback((message: HTMLElement) => {
    stick.current = false;
    setFollowing(false);
    // Not away from what is being written, nor from another pane.
    const at = document.activeElement;
    const pane = at?.closest('.pane');
    if (!isTextField(at) && (!pane || pane === box.current?.closest('.pane'))) message.focus({ preventScroll: true });
    message.scrollIntoView({ block: 'start' });
    // A library page may still cover this: its place is restored when that closes.
    recordScroll();
  }, [recordScroll]);
  // The reader scrolls: they are not taken away from there any more. Told by what they use for
  // it, as loading earlier parts causes scroll events too.
  const endJump = () => { setJump(null); onJumped(); };
  const scrollInput = {
    onWheel: (e: React.WheelEvent) => { if (e.deltaY && !e.ctrlKey) endJump(); },
    onTouchMove: endJump,
    // On the scrollbar, which may lie over the content.
    onMouseDown: (e: React.MouseEvent) => { if (e.target === e.currentTarget && e.clientX > e.currentTarget.getBoundingClientRect().right - 18) endJump(); },
    onKeyDown: (e: React.KeyboardEvent) => { if (/^(Arrow(Up|Down)|Page(Up|Down)|Home|End| )$/.test(e.key)) endJump(); },
  };
  // Check on scroll, resize, and each committed cursor (including empty pages
  // and a short transcript that doesn't have a scrollbar). On phones, pace
  // automatic scans through sparse history to leave room for relay polling.
  const autoTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const checkEarlier = useCallback(() => {
    const el = box.current;
    if (!el || working && stick.current && blocks.length > 0 || !shouldLoadEarlier(el, state, Boolean(wanted && !changesOnly))) return;
    if (autoTimer.current !== undefined) return;
    const delay = phoneMode() ? Math.max(0, 2000 - (Date.now() - lastEarlier.current)) : 0;
    autoTimer.current = setTimeout(() => {
      autoTimer.current = undefined;
      if (box.current && !(working && stick.current && blocks.length > 0) && shouldLoadEarlier(box.current, state, Boolean(wanted && !changesOnly))) loadEarlier();
    }, delay);
  }, [state, wanted, changesOnly, loadEarlier, working, blocks.length]);
  const checkEarlierRef = useRef(checkEarlier);
  checkEarlierRef.current = checkEarlier;
  useEffect(() => {
    checkEarlier();
    return () => {
      clearTimeout(autoTimer.current);
      autoTimer.current = undefined;
    };
  }, [checkEarlier, blocks, state.nextBefore]);
  const chapterEntries = Object.entries(chapters ?? {}).filter((entry): entry is [string, string] => Boolean(entry[1]))
    .sort(([a], [b]) => Number(a.split(':')[0]) - Number(b.split(':')[0]) || Number(a.split(':')[1]) - Number(b.split(':')[1]));
  useLayoutEffect(() => {
    if (!wanted || changesOnly || !state.synced || state.loading) return;
    const target = ownElement(inner.current, `[data-message-key="${CSS.escape(wanted)}"]`);
    if (target && box.current) {
      showMessage(target);
      if (jump) setJump(null);
      else onJumped();
    } else if (!jump) {
      // The log may have changed since the search read it: once the place it was at is loaded, it is gone.
      if (state.older === 'error' || !state.hasOlder || (state.nextBefore ?? Infinity) <= Number(wanted.split(':')[0])) onJumped();
      else if (state.older === 'idle') state.loadEarlier();
    } else if (state.older === 'error' || !state.hasOlder) {
      chapterToggle.current?.focus();
      setJumpFailed(true);
      setJump(null);
    } else if (state.older === 'idle') {
      stick.current = false;
      state.loadEarlier();
    }
  }, [jump, wanted, showMessage, onJumped, blocks, changesOnly, state.older, state.hasOlder, state.nextBefore, state.loadEarlier, state.synced, state.loading]);

  useLayoutEffect(() => {
    if (!reveal || changesOnly) return;
    const group = ownElement(inner.current, `[data-block-key="${CSS.escape(reveal.block)}"]:not(.tx-activity, .tx-activity-one)`);
    if (!group) return;
    const target = (reveal.item ? group.querySelector<HTMLElement>(`[data-recap-item="${CSS.escape(reveal.item)}"]`) :
      reveal.file ? group.querySelector<HTMLElement>(`[data-recap-file="${CSS.escape(reveal.file)}"]`) : null) ?? group;
    stick.current = false;
    setFollowing(false);
    target.tabIndex = -1;
    target.focus({ preventScroll: true });
    target.scrollIntoView({ block: 'center' });
    recordScroll();
  }, [reveal, changesOnly, recordScroll]);

  const bookmarks = new Map(chapterEntries.map(([key, name]) => [bookmarkedBlock(key, blocks), { key, name }]));
  let lastUser = -1;
  if (pending.length === 0 && !showing) for (let i = blocks.length - 1; i >= 0 && lastUser < 0; i--) if (blocks[i].kind === 'user') lastUser = i;
  const lastPrompt = allBlocks.filter(b => b.kind === 'user').at(-1);
  const resendLast = prompt && lastPrompt?.kind === 'user' && !lastPrompt.editOnly && !working && !changesOnly && pending.length === 0
    ? () => prompt.onResend(lastPrompt.text) : null;
  const empty = !state.loading && blocks.length === 0 && pending.length === 0 && !showing;
  return (
    <TranscriptProviderContext.Provider value={provider}>
    <div className="tx-wrap tx-with-chapters" data-provider={provider}>
      <ConnectionStatus feed={feed} state={state} waiting={waiting || !live && pending.some(p => p.state === 'sent')} reconnect={reconnect ?? state.refresh} />
      {!changesOnly && chapterEntries.length > 0 && <div className="chapter-bar">
        <button type="button" className="foot-pick chapter-toggle" ref={chapterToggle} aria-expanded={chapterOpen} onClick={() => setChapterOpen(v => !v)}>
          <Bookmark size={14} aria-hidden="true" /> {t('chapter.title')} ({chapterEntries.length}) <ChevronDown size={12} aria-hidden="true" />
        </button>
        {chapterOpen && <ul className="chapter-list">
          {chapterEntries.map(([key, name]) => <li key={key}>
            {editingChapter === key ? <form onSubmit={e => { e.preventDefault(); if (chapterDraft.trim()) onChapter?.(key, chapterDraft.trim()); setEditingChapter(null); }}>
              <input aria-label={t('chapter.rename')} value={chapterDraft} onChange={e => setChapterDraft(e.target.value)} autoFocus onKeyDown={e => { if (e.key === 'Escape' && !e.nativeEvent.isComposing && e.nativeEvent.keyCode !== 229) setEditingChapter(null); }} />
              <Button type="submit" small disabled={!chapterDraft.trim()}>{t('common.save')}</Button>
            </form> : <>
              <button type="button" className="chapter-link" title={name} onClick={() => { setChapterOpen(false); setJumpFailed(false); endJump(); setJump(key); }}>{name}</button>
              <IconButton className="icon-sm" label={`${t('chapter.rename')} · ${name}`} title={t('chapter.rename')} onClick={() => { setChapterDraft(name); setEditingChapter(key); }}><Pencil size={13} aria-hidden="true" /></IconButton>
              <IconButton className="icon-sm" label={`${t('chapter.remove')} · ${name}`} title={t('chapter.remove')} onClick={() => onChapter?.(key, null)}><X size={14} aria-hidden="true" /></IconButton>
            </>}
          </li>)}
        </ul>}
      </div>}
      {wanted && !changesOnly && <LoadingMessage className="small muted chapter-status" />}
      {jumpFailed && !changesOnly && <p className="small inline-error chapter-status" role="alert">{t('chapter.missing')}</p>}
      <EarlierScrollAnchor box={box} inner={inner} stick={stick} revision={state.earlierRevision} rows={rows} onRestored={recordScroll}>
      <div ref={box} className="tx" data-following={following} onScroll={onScroll} {...scrollInput} tabIndex={0} role="log" aria-label={t('tx.label')} aria-live="off">
        <div ref={inner} className="tx-inner">
          <ShowMessageContext.Provider value={showMessage}>{history}</ShowMessageContext.Provider>
          {state.hasOlder && (
            <Button type="button" small className="tx-earlier" disabled={state.older === 'loading'} aria-busy={state.older === 'loading'} aria-live="polite" onClick={loadEarlier}>
              {state.older === 'loading' ? t('common.loading') : t('tx.loadEarlier')}
            </Button>
          )}
          {state.older === 'error' && (
            <InlineError>
              {t('tx.earlierError')}
            </InlineError>
          )}
          {state.partial && <p className="muted small">{t('tx.partial')}</p>}
          {state.loading && state.events.length === 0 && <Skeleton lines={5} />}
          {state.error && state.events.length === 0 && !state.loading && (
            <InlineError as="div">
              {t(state.notShared ? 'phoneApp.notShared' : 'tx.error')}{' '}
              <button type="button" className="link-btn" onClick={state.refresh}>
                {t('common.retry')}
              </button>
            </InlineError>
          )}
          {empty && !history && !state.error && (changesOnly || !state.hasOlder) && <p className="muted">{changesOnly ? t(state.hasOlder ? 'tx.noLoadedChanges' : 'tx.noChanges') : t(onChapter ? 'tx.emptyBookmark' : 'tx.empty')}</p>}
          {/* No longer shared with this phone: a reply it was following goes too. */}
          {!state.notShared && <RecapTargetContext.Provider value={reveal}><OpenActivitiesContext.Provider value={openActivities}>
            <ResendLastContext.Provider value={resendLast}>
            <LiveTail
              feed={feed}
              blocks={allBlocks}
              ready={state.synced}
              historyUnavailable={Boolean(state.error)}
              pending={outbox}
              shownPending={pending}
              changesOnly={changesOnly}
              onWaiting={setWaiting}
              onRetry={onRetry}
              onCopy={onCopy}
              onDiscard={onDiscard}
              onShowing={setShowing}
            >
              {rows.map(b => Array.isArray(b) ? (
                <ActivityGroup key={b[0].key} blocks={b} active={live || state.activeRun} />
              ) : (
                <Fragment key={b.key}>
                {b.kind === 'user' && plansBefore.has(b.key) && <PlanBox key={plansBefore.get(b.key)!.key} past plan={plansBefore.get(b.key)!} />}
                <BlockView block={b} readMore={state.readMore} actions={b === blocks[lastUser] ? prompt : undefined} rewind={rewind} fork={fork} chapterName={bookmarks.get(b.key)?.name} chapterSaved={bookmarks.get(b.key)?.key} onChapter={onChapter} />
                {b === blocks.at(-1) && !showing && (b.kind === 'error' || b.kind === 'say' && provider === 'claude' && isTurnFailure(b.text)) && <ResendLast />}
                </Fragment>
              ))}
            </LiveTail>
            </ResendLastContext.Provider>
          </OpenActivitiesContext.Provider></RecapTargetContext.Provider>}
          {!changesOnly && !state.notShared && plans.current && <PlanBox key={plans.current.key} plan={plans.current} working={working} />}
          {/* Always laid out (hidden when idle), so a turn starting or stopping does not
              move the conversation. */}
          {!changesOnly && (working ? (
            <span className="tx-live" role="status">
              <span className="typing" aria-hidden="true">
                <span />
                <span />
                <span />
              </span>
              {question && <span>{t('approvals.asks')}</span>}
              <WorkingLabel feed={state.notShared || question === 'blocking' || health ? null : feed} events={state.events}>
                {question ? '' : health ? t(health.provider_active ? 'tx.quietActive' : 'tx.quietUnverified', {
                  time: new Date(health.last_progress_at).toLocaleTimeString(lang, { hour: '2-digit', minute: '2-digit' }),
                }) : t(pending.some(p => p.state === 'sending' || p.state === 'sent') ? 'tx.activity.thinking'
                  : activityLabel(blocks.at(-1), state.events.at(-1), showing && !waiting))}
              </WorkingLabel>
            </span>
          ) : <span className="tx-live-idle" aria-hidden="true" />)}
        </div>
      </div>
      </EarlierScrollAnchor>
      {!following && (blocks.length > 0 || pending.length > 0 || showing || working) && (
        <button type="button" className="tx-new" onClick={() => { endJump(); toBottom(); }}>
          <ArrowDown size={14} aria-hidden="true" />
          {unseen > 0 ? t('tx.newCount', { n: unseen }) : t('tx.toBottom')}
        </button>
      )}
    </div>
    </TranscriptProviderContext.Provider>
  );
});

export { useSessionEvents, prefetchSessionEvents, type SessionEventsState } from './sessionEvents';
export { shortPath, type PromptActions } from './TranscriptBlocks';
