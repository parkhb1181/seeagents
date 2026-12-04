import { PALETTE_KEY, type PaneCommand } from './CommandPalette';
import { RewindDialog } from './RewindDialog';
import type { RewindTarget } from '../lib/checkpoints';
import { Suspense, lazy, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react';
import { ApiError } from '../api';
import { phoneMode } from '../lib/phone';
import { drawerOpen, setDrawerOpen } from '../lib/terminals';
import { TerminalDrawer } from './TerminalDrawer';
import { LimitBanner } from './LimitBanner';
import { useT } from '../i18n';
import { folderOf, sessionKey } from '../lib/status';
import { useSettings, useSessionMeta } from '../state/app';
import type { BoardSession, QuotaWindow, PaneRef } from '../types';
import { SubagentDock } from './Subagents';
import { Transcript } from './Transcript';
import { useSessionEvents } from './sessionEvents';
import { addPending, reconcilePending, type Pending } from '../lib/live';
import { useDocumentVisible, useFollowLive, useLiveSelect, useLiveStore } from '../lib/useLive';
import { shallowEqualProps } from '../lib/share';
import { Skeleton, StateCard } from './ui';
import { phoneHasTranscript } from '../lib/pane';
import { SessionComposer, type Outbox, type ComposerInsert, selRunning } from './SessionComposer';
import { PaneHeader } from './PaneHeader';

const ReviewPanel = lazy(() => import('./Review').then((m) => ({ default: m.ReviewPanel })));

export interface PaneAccount {
  name: string;
  five: number | null;
  /** Plan name (e.g. "Max") for the quota card header. */
  plan?: string | null;
  /** 5-hour and weekly windows, for the quota card. */
  windows?: QuotaWindow[];
}

/** Where a dragged session lands: over the whole pane, or as a new pane on its left/right. */
export type DropZone = 'replace' | 'left' | 'right' | 'top' | 'bottom';

/** Share of the pane width, at each edge, that means "split" rather than "open here". */
const EDGE = 0.25;

/**
 * Drop target shown while a session is dragged from the sidebar. Nothing is drawn until
 * the pointer is over the pane; then only the area the session would take is tinted,
 * with one label: the centre replaces this pane, the outer quarter on either side splits.
 */
export function DropTarget({
  canSplit,
  canReplace = true,
  hover,
  onHover,
}: {
  canSplit: boolean;
  canReplace?: boolean;
  hover: DropZone | null;
  onHover: (zone: DropZone | null) => void;
}) {
  const { t } = useT();
  const pick = (e: { clientX: number; clientY: number; currentTarget: HTMLElement }) => {
    const r = e.currentTarget.getBoundingClientRect();
    const fx = r.width > 0 ? (e.clientX - r.left) / r.width : 0.5;
    const fy = r.height > 0 ? (e.clientY - r.top) / r.height : 0.5;
    // The nearest edge within the outer quarter splits; the middle replaces.
    const edges: [DropZone, number][] = [
      ['left', fx],
      ['right', 1 - fx],
      ['top', fy],
      ['bottom', 1 - fy],
    ];
    const [near, dist] = edges.reduce((a, b) => (b[1] < a[1] ? b : a));
    const zone: DropZone | null = canSplit && (dist < EDGE || !canReplace) ? near : canReplace ? 'replace' : null;
    if (zone !== hover) onHover(zone);
  };
  return (
    <div className="drop-overlay" onMouseEnter={pick} onMouseMove={pick} onMouseLeave={() => onHover(null)}>
      {hover && (
        <div className={`drop-preview drop-${hover}`}>
          <span className="drop-pill">{hover === 'replace' ? t('pane.dropOpen') : t('pane.dropSplit')}</span>
        </div>
      )}
    </div>
  );
}

export interface PaneProps {
  paneRef: PaneRef;
  session: BoardSession | undefined;
  /** The sessions to switch to from the title menu (read when it opens). */
  getSessions: () => BoardSession[];
  index: number;
  count: number;
  focused: boolean;
  /** Subagents are shown in the one-line dock above the composer. */
  showDock: boolean;
  showClose: boolean;
  account: PaneAccount | null;
  boardReady: boolean;
  refreshBoard: () => void;
  drag: { canSplit: boolean; hover: DropZone | null; onHover: (zone: DropZone | null) => void } | null;
  onFocus: (index: number) => void;
  onClose: (index: number) => void;
  onSwitch: (index: number, ref: PaneRef) => void;
  onOpenBranch: (ref: PaneRef) => void;
  /** Width weight set by the splitters. */
  style?: CSSProperties;
  /** The phone stack retains the last pane for its draft, not its background requests. */
  phoneActive?: boolean;
  phoneReady?: boolean;
  onBack?: () => void;
}

/**
 * One session's pane. Memoized: the board poll, other panes and the sidebar do not
 * re-render it unless its own session (or layout slot) changed.
 */
export const Pane = memo(PaneView, (a, b) => shallowEqualProps(a as unknown as Record<string, unknown>, b as unknown as Record<string, unknown>, ['style']));

/** A session followed live this long after it stops (its last frames, the transcript catching up). */


// A layout change can remount a session in a different split while a request is in flight.
const paneLocations = new WeakMap<PaneProps['onSwitch'], Map<string, { index: number; openBranch: PaneProps['onOpenBranch'] }>>();

function PaneView({
  paneRef,
  session,
  getSessions,
  index,
  count,
  focused,
  showDock,
  showClose,
  account,
  boardReady,
  refreshBoard,
  drag,
  onFocus,
  onClose,
  onSwitch: switchAt,
  onOpenBranch,
  style,
  phoneActive = true,
  phoneReady = true,
  onBack,
}: PaneProps) {
  const { t } = useT();
  const [changesOnly, setChangesOnly] = useState(false);
  const [review, setReview] = useState(false);
  // The folder's terminal folds out under the conversation; open drawers come back after a reload.
  const [terminal, setTerminalState] = useState(() => drawerOpen(sessionKey(paneRef)));
  const setTerminal = useCallback((open: boolean) => { setTerminalState(open); setDrawerOpen(sessionKey(paneRef), open); }, [paneRef]);
  useEffect(() => {
    if (!focused || !session || phoneMode()) return;
    const onCommand = (event: Event) => {
      const command = (event as CustomEvent<PaneCommand>).detail;
      if (command === 'review') setReview((v) => !v);
      if (command === 'terminal') setTerminal(!terminal);
    };
    window.addEventListener(PALETTE_KEY, onCommand);
    return () => window.removeEventListener(PALETTE_KEY, onCommand);
  }, [focused, session, terminal, setTerminal]);
  const [insert, setInsert] = useState<ComposerInsert | null>(null);
  const [rewindTarget, setRewindTarget] = useState<RewindTarget | null | undefined>(undefined);
  const onRewind = useCallback((target: RewindTarget) => setRewindTarget(target), []);
  const toComposer = useCallback(
    (text: string, mode: ComposerInsert['mode']) => setInsert((cur) => ({ text, mode, seq: (cur?.seq ?? 0) + 1 })),
    [],
  );
  const promptActions = useMemo(
    () => ({ onEdit: (text: string) => toComposer(text, 'replace'), onResend: (text: string) => toComposer(text, 'send') }),
    [toComposer],
  );
  const here = sessionKey(paneRef);
  const { meta, update } = useSessionMeta();
  const chapters = meta[here]?.chapters;
  const saveChapter = useCallback((key: string, name: string | null) => update(here, { chapters: { [key]: name } }), [here, update]);
  useEffect(() => setRewindTarget(undefined), [here]);
  const [pending, setPending] = useState<Pending[]>([]);
  const [sendRevision, setSendRevision] = useState(0);
  const retries = useRef(new Map<number, () => void>());
  const pendingHere = useMemo(() => pending.filter((p) => p.key === here), [pending, here]);
  useLayoutEffect(() => {
    const locations = paneLocations.get(switchAt) ?? new Map();
    paneLocations.set(switchAt, locations);
    locations.set(here, { index, openBranch: onOpenBranch });
    return () => { locations.delete(here); };
  }, [here, index, switchAt, onOpenBranch]);
  const onSwitch = useCallback((ref: PaneRef) => {
    const locations = paneLocations.get(switchAt);
    const source = locations?.get(here);
    if (source) switchAt(source.index, ref);
    else (locations?.values().next().value?.openBranch ?? onOpenBranch)(ref);
  }, [here, switchAt, onOpenBranch]);
  // Owned sessions stream their reply; a message just sent from here may start one.
  // The feed is a store: each frame re-renders only what reads it (the reply), not the pane.
  const visible = useDocumentVisible();
  const { settings, redactApplied } = useSettings();
  const feed = useLiveStore(here, redactApplied ?? settings.privacy.redactSecrets);
  const liveRunning = useLiveSelect(feed, selRunning);
  // Pane is keyed by session. Once followed, reopen it on return even if
  // the turn finished while the tab was hidden.
  const followed = useRef(false);
  if (session?.managed || pendingHere.length > 0) followed.current = true;
  const phone = phoneMode();
  const hasTranscript = !phone || phoneHasTranscript(paneRef.provider);
  // The phone keeps its layout locally. Opening a past session there does not add
  // it to the desktop board, but its paged transcript is still available by id.
  const recovering = followed.current && !session;
  const archive = (phone || recovering) && hasTranscript && !session;
  const state = useSessionEvents(paneRef, focused, phoneActive && (!phone || visible) && hasTranscript && (Boolean(session) || archive), session?.status === 'running' || liveRunning, archive && !recovering);
  const reconnect = useFollowLive(feed, paneRef.provider, paneRef.id,
    followed.current && visible && phoneActive && phoneReady && (!phone || focused && Boolean(session)), state.refresh);
  const rewindMessages = useMemo(() => state.events.filter((e) => e.kind === 'user').map((e) => ({ offset: e.offset, text: e.text, at: e.timestamp })), [state.events]);
  const userTexts = useMemo(() => state.events.filter((e) => e.kind === 'user').map((e) => e.text), [state.events]);
  const userTextsRef = useRef(userTexts);
  userTextsRef.current = userTexts;
  const getHistory = useCallback(() => userTextsRef.current, []);
  useEffect(() => setPending((l) => reconcilePending(l, here, userTexts, Date.now())), [userTexts, here]);
  const waiting = pendingHere.some((p) => p.state === 'sent');
  useEffect(() => {
    if (!waiting) return;
    const timer = setInterval(() => setPending((l) => reconcilePending(l, here, userTextsRef.current, Date.now())), 10_000);
    return () => clearInterval(timer);
  }, [waiting, here]);
  const seq = useRef(0);
  const discard = useCallback((id: number) => {
    retries.current.delete(id);
    setPending((l) => l.filter((p) => p.id !== id));
  }, []);
  const outbox = useMemo<Outbox>(
    () => ({
      discard,
      add: (text) => {
        const id = ++seq.current;
        setChangesOnly(false);
        setSendRevision(n => n + 1);
        setPending((l) => addPending(l, { id, key: here, text, at: Date.now(), state: 'sending' }, userTextsRef.current));
        return id;
      },
      sent: (id, key) => {
        retries.current.delete(id);
        setPending((l) => l.map((p) => (p.id === id ? { ...p, key, state: 'sent', error: undefined } : p)));
        state.refresh();
      },
      failed: (id, msg, retry) => {
        retries.current.set(id, retry);
        setPending((l) => l.map((p) => (p.id === id ? { ...p, state: 'failed', error: msg } : p)));
      },
    }),
    [here, state.refresh, discard],
  );
  const retry = useCallback((id: number) => {
    const again = retries.current.get(id);
    if (!again) return;
    setChangesOnly(false);
    setSendRevision(n => n + 1);
    setPending((l) => l.map((p) => (p.id === id ? { ...p, state: 'sending', at: Date.now(), error: undefined } : p)));
    again();
  }, []);
  const n = index + 1;
  const title = session ? `${session.title || t('sidebar.untitled')} · ${folderOf(session)}` : paneRef.id;
  const onReviewInsert = useCallback((text: string) => toComposer(text, 'append'), [toComposer]);
  const focusHere = () => onFocus(index);

  return (
    <section
      className={`pane${focused ? ' focused' : ''}`}
      aria-label={t('pane.label', { n })}
      aria-current={focused && count > 1 ? 'true' : undefined}
      data-pane={index}
      style={style}
      tabIndex={-1}
      onMouseDownCapture={focused ? undefined : focusHere}
      onFocusCapture={focused ? undefined : focusHere}
    >
      {drag && <DropTarget canSplit={drag.canSplit} hover={drag.hover} onHover={drag.onHover} />}

      <PaneHeader
        paneRef={paneRef} session={session} getSessions={getSessions} onSwitch={onSwitch}
        title={title} n={n} hasTranscript={hasTranscript} archive={archive} onBack={onBack}
        changesOnly={changesOnly} review={review} terminal={terminal}
        onToggleChanges={() => setChangesOnly(v => !v)} onToggleReview={() => setReview(v => !v)}
        onToggleTerminal={() => setTerminal(!terminal)} onClose={showClose ? () => onClose(index) : undefined}
      />

      {session?.limit && !phoneMode() && <LimitBanner session={session} onSwitch={onSwitch} />}
      {session ? (
        <>
          {!hasTranscript ? (
            <div className="tx-wrap"><StateCard title={t('pane.phoneTranscriptUnavailable')} /></div>
          ) : review ? (
            <Suspense fallback={<div className="tx-wrap"><Skeleton lines={3} /></div>}>
              <ReviewPanel key={here} pane={paneRef} title={title} onInsert={onReviewInsert} session={session} events={state.events} running={liveRunning || session.status === 'running' || session.status === 'needs'} />
            </Suspense>
          ) : (
            <Transcript
              state={state}
              live={session.status === 'running' || liveRunning}
              changesOnly={changesOnly}
              pending={pendingHere}
              sendRevision={sendRevision}
              feed={feed}
              reconnect={reconnect}
              onRetry={retry}
              onDiscard={discard}
              rewind={phoneMode() || session.status === 'running' || session.status === 'needs' || state.activeRun || pendingHere.length > 0 ? undefined : onRewind}
              onUndoRewind={phoneMode() || session.status === 'running' || session.status === 'needs' || state.activeRun || pendingHere.length > 0 ? undefined : () => setRewindTarget(null)}
              chapters={chapters}
              onChapter={saveChapter}
              fork={!phone && session.provider !== 'antigravity' && session.status !== 'running' && session.status !== 'needs' && !state.activeRun && !pendingHere.length ? onRewind : undefined}
              prompt={session.status === 'needs' ? undefined : promptActions}
            />
          )}
          {rewindTarget !== undefined && <RewindDialog session={session} target={rewindTarget} messages={rewindMessages}
            onClose={() => setRewindTarget(undefined)}
            onBranch={(id) => { setRewindTarget(undefined); if (rewindTarget?.after) onOpenBranch({ provider: session.provider, id }); else onSwitch({ provider: session.provider, id }); }} />}
          {phoneActive && hasTranscript && showDock && session.subagents.length > 0 && (
            <SubagentDock provider={session.provider} sessionId={session.id} subs={session.subagents} />
          )}
          <SessionComposer phoneActive={phoneActive} phoneReady={phoneReady} session={session} account={account} activeRun={state.activeRun} title={title} outbox={outbox} onSwitch={onSwitch} insert={insert} getHistory={getHistory} feed={feed} refreshBoard={refreshBoard} />
          {terminal && !phoneMode() && (
            <TerminalDrawer pane={paneRef} onCollapse={() => setTerminal(false)} />
          )}
        </>
      ) : archive && (recovering || !(state.error instanceof ApiError && state.error.status === 404)) ? (
        <Transcript state={state} feed={feed} reconnect={reconnect} live={false} changesOnly={changesOnly} chapters={chapters} onChapter={saveChapter} />
      ) : (
        <div className="pane-missing">
          {boardReady || (archive && state.error instanceof ApiError && state.error.status === 404) ? (
            <StateCard title={t('pane.missingTitle')} body={t('pane.missingBody')} action={{ label: t('pane.close', { n }), onClick: () => onClose(index) }} />
          ) : (
            <StateCard title={t('common.loading')} />
          )}
        </div>
      )}
    </section>
  );
}

export type { ComposerInsert } from './SessionComposer';
