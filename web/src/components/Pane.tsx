import type { BoardProvider } from '../types';
import { PALETTE_KEY, type PaneCommand } from './CommandPalette';
import { RewindDialog, useUndoAvailable } from './RewindDialog';
import type { RewindTarget } from '../lib/checkpoints';
import { reviewDraft, useReviewNotes } from '../lib/reviewNotes';
import { carryOver } from '../lib/handoffCarry';
import { confirmQueued } from '../lib/sessionQueue';
import { Suspense, lazy, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type MouseEvent as ReactMouseEvent } from 'react';
import { ConversationHistory } from './ConversationHistory';
import { withoutHandoff, type Conversation, type ConversationLink } from '../lib/conversations';
import { api, ApiError } from '../api';
import { phoneMode } from '../lib/phone';
import { isTextField } from '../lib/textField';
import { drawerOpen, setDrawerOpen } from '../lib/terminals';
import { TerminalDrawer } from './TerminalDrawer';
import { ReturnRecap } from './ReturnRecap';
import type { RecapTarget } from '../lib/returnSummary';
import { LimitBanner } from './LimitBanner';
import { useT } from '../i18n';
import { folderOf, sessionKey } from '../lib/status';
import { useSettings, useSessionMeta } from '../state/app';
import type { BoardSession, PaneRef, MessageTarget } from '../types';
import type { OpenAgent } from './AgentsButton';
import { Transcript } from './Transcript';
import { useSessionEvents } from './sessionEvents';
import { readRecoveryRows } from '../lib/recoveryStorage';
import { pendingOutbox, type Pending } from '../lib/live';
import { useDocumentVisible, useFollowLive, useLiveSelect, useLiveStore } from '../lib/useLive';
import { shallowEqualProps } from '../lib/share';
import { Loading, Skeleton, StateCard } from './ui';
import { handoffBlockReason, inFlightMessages, phoneHasTranscript } from '../lib/pane';
import { SessionComposer, type Outbox, type ComposerInsert, selRunning } from './SessionComposer';
import { PaneHeader } from './PaneHeader';
import { AuthHelpContext, type AuthHelp } from './AuthNotice';
import { PaneAsks } from './Approvals';
import { approvalList, hookAsksFor } from '../lib/approvals';
import { lastUserAt, turnStartedAt } from '../lib/turnElapsed';

const ReviewPanel = lazy(() => import('./Review').then((m) => ({ default: m.ReviewPanel })));

/** Drag a pane by its header (onto another pane: swap or split), or move it a column over. */
export interface PaneMoves {
  /** Mouse down on the header: may become a drag of this pane. */
  onDragHead: (index: number, e: ReactMouseEvent) => void;
  /** Trade places with the pane in the column on the left (-1) or right (1). */
  onMove: (index: number, dir: -1 | 1) => void;
}

export interface PaneProps {
  paneRef: PaneRef;
  session: BoardSession | undefined;
  /** The sessions to switch to from the title menu (read when it opens). */
  getSessions: () => BoardSession[];
  index: number;
  count: number;
  focused: boolean;
  reading?: boolean;
  observePane?: React.Ref<HTMLElement>;
  conversation?: Conversation;
  onHandoff?: (link: ConversationLink) => void;
  requestNavigation?: React.ReactNode;
  showClose: boolean;
  boardReady: boolean;
  refreshBoard: () => void;
  /** Header drag and Move left/right (none on the phone). */
  moves?: PaneMoves;
  /** A column exists on the left / right to move this pane into. */
  canMoveLeft?: boolean;
  canMoveRight?: boolean;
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
  /** Open one of the session's running agents from the header's agents badge. */
  onAgent?: OpenAgent;
  /** The message a search found, in this session or an earlier part of its conversation. */
  jumpTo?: MessageTarget | null;
  onJumped?: () => void;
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
  reading = focused,
  observePane,
  requestNavigation, conversation, onHandoff,
  showClose,
  boardReady,
  refreshBoard,
  moves,
  canMoveLeft = false,
  canMoveRight = false,
  onFocus,
  onClose,
  onSwitch: switchAt,
  onOpenBranch,
  style,
  phoneActive = true,
  phoneReady = true,
  onBack,
  onAgent,
  jumpTo = null,
  onJumped,
}: PaneProps) {
  const { t } = useT();
  const [changesOnly, setChangesOnly] = useState(false);
  const [review, setReview] = useState(false);
  const [recapTarget, setRecapTarget] = useState<RecapTarget | null>(null);
  const revealRecap = (target: RecapTarget) => {
    setReview(false);
    setChangesOnly(false);
    setRecapTarget(target);
    onJumped?.();
  };
  // They cover the message or leave it out.
  useEffect(() => {
    if (!jumpTo) return;
    setReview(false);
    setChangesOnly(false);
  }, [jumpTo]);
  // Opened while the message is looked for: it is not wanted any more.
  useEffect(() => { if (review || changesOnly) onJumped?.(); }, [review, changesOnly]);
  // Nor once something is written, here or elsewhere. A terminal takes its keys without an `input`.
  useEffect(() => {
    if (!jumpTo || !onJumped) return;
    const onInput = () => onJumped();
    const onKey = (e: KeyboardEvent) => {
      if (isTextField(e.target) && !e.metaKey && !e.ctrlKey && !/^(Shift|Alt|CapsLock|Tab|Escape)$/.test(e.key)) onJumped();
    };
    window.addEventListener('input', onInput, true);
    window.addEventListener('keydown', onKey, true);
    return () => { window.removeEventListener('input', onInput, true); window.removeEventListener('keydown', onKey, true); };
  }, [jumpTo, onJumped]);
  const jump = review || changesOnly ? null : jumpTo;
  const jumpHere = jump?.session === sessionKey(paneRef) ? jump.message : null;
  // Line notes outlive closing the review, a restart and a handoff, until they are sent.
  const [reviewNotes, setReviewNotes] = useReviewNotes(sessionKey(paneRef));
  // What is being written there outlives closing it as well.
  const draft = useMemo(reviewDraft, [sessionKey(paneRef)]);
  // The folder's terminal folds out under the conversation; open drawers come back after a reload.
  const [terminal, setTerminalState] = useState(() => drawerOpen(sessionKey(paneRef)));
  const [launchNative, setLaunchNative] = useState(false);
  const [native, setNative] = useState<{ command: string; sent?: () => void; closed?: () => void } | null>(null);
  useEffect(() => {
    // Collapsing detaches from the CLI. Only an explicit command requests a launch.
    if (!terminal || !session) setLaunchNative(false);
    if (!session || (!terminal && native?.sent)) setNative(null);
  }, [terminal, Boolean(session)]);
  useEffect(() => native?.closed, [native]);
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
    (text: string, mode: ComposerInsert['mode'], fork?: boolean) => setInsert((cur) => ({ text, mode, fork, seq: (cur?.seq ?? 0) + 1 })),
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
  // Also when the handoff was only confirmed later, or something could not move at first.
  const cwd = session?.cwd;
  useEffect(() => {
    if (phoneMode() || !conversation || sessionKey(conversation.head) !== here) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let stopped = false;
    const carry = async () => {
      let left = 0;
      // A branch starts beside the session it left: what waits in the earlier part is that one's.
      for (const link of conversation.links) if (!link.branch) left += await carryOver(link.from, conversation.head, cwd);
      if (left && !stopped) timer = setTimeout(() => void carry(), 15_000);
    };
    void carry();
    return () => { stopped = true; clearTimeout(timer); };
  }, [conversation, here, cwd]);
  // Asked again after the rewind dialog closes: a restore there leaves a state to undo.
  const [rewindRevision, setRewindRevision] = useState(0);
  const pending = useSyncExternalStore(pendingOutbox.subscribe, pendingOutbox.get, pendingOutbox.get);
  useEffect(() => {
    const abort = new AbortController();
    const local = readRecoveryRows<Pending>(here);
    if (phoneMode()) pendingOutbox.restore(local);
    else void api.recoveryRows(paneRef.provider, paneRef.id, abort.signal)
      .then(rows => {
        if (!abort.signal.aborted) pendingOutbox.restore(local, rows);
      }).catch(() => { if (!abort.signal.aborted) pendingOutbox.restore(local); });
    return () => abort.abort();
  }, [here, paneRef.provider, paneRef.id]);
  const [sendRevision, setSendRevision] = useState(0);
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
  const recoveredReply = useLiveSelect(feed, s => Boolean(s?.done && s.text));
  // Pane is keyed by session. Once followed, reopen it on return even if
  // the turn finished while the tab was hidden.
  const followed = useRef(false);
  if (session?.managed || pendingHere.length > 0) followed.current = true;
  const phone = phoneMode();
  const hasTranscript = !phone || phoneHasTranscript(paneRef.provider);
  // The phone keeps its layout locally. Opening a past session there does not add
  // it to the desktop board, but its paged transcript is still available by id.
  const recovering = followed.current && !session;
  const archive = (phone || boardReady || recovering) && hasTranscript && !session;
  const state = useSessionEvents(paneRef, focused, phoneActive && (!phone || visible) && hasTranscript && (Boolean(session) || archive), session?.status === 'running' || liveRunning, archive && !recovering);
  // An archived session whose transcript was deleted would stay in the archive for good.
  // Only the server's own answer counts, and not about an agent that is off: none of its
  // sessions are found then.
  const gone = !phone && archive && !recovering && settings.providers[paneRef.provider]
    && state.error instanceof ApiError && state.error.status === 404 && state.error.message === 'session_not_found';
  // Its folder may only be out of reach (a drive that is not connected): it stays then.
  const unreachable = settings.providers[paneRef.provider] && state.error instanceof ApiError && state.error.message === 'session_unreachable';
  const leaveArchive = gone && meta[here]?.archived === true;
  const [leftArchive, setLeftArchive] = useState(false);
  useEffect(() => {
    if (!leaveArchive) return;
    setLeftArchive(true);
    update(here, { archived: false });
  }, [leaveArchive]);
  const reconnect = useFollowLive(feed, paneRef.provider, paneRef.id,
    followed.current && visible && phoneActive && phoneReady && (!phone || focused && Boolean(session)), state.refresh, focused, visible && Boolean(session || archive));
  const seed = conversation?.links.at(-1)?.marker;
  const visibleEvents = useMemo(() => withoutHandoff(state.events, seed), [seed, state.events]);
  const displayState = useMemo(() => visibleEvents === state.events ? state : { ...state, events: visibleEvents }, [state, visibleEvents]);
  const history = conversation && <ConversationHistory chat={conversation} changesOnly={changesOnly} redact={redactApplied ?? settings.privacy.redactSecrets}
    jumpTo={jumpHere ? null : jump} onJumped={onJumped} />;
  const rewindMessages = useMemo(() => visibleEvents.filter((e) => e.kind === 'user').map((e) => ({ offset: e.offset, text: e.text, at: e.timestamp })), [visibleEvents]);
  const userTexts = useMemo(() => visibleEvents.filter((e) => e.kind === 'user').map((e) => e.text), [visibleEvents]);
  const userTextsRef = useRef(userTexts);
  userTextsRef.current = userTexts;
  const getHistory = useCallback(() => userTextsRef.current, []);
  const eventsRef = useRef(state.events);
  eventsRef.current = state.events;
  // The API can have a fresh page while gap filling or React is still showing
  // the old one. Only acknowledge sends against committed, visible history.
  useLayoutEffect(() => {
    if (state.synced) pendingOutbox.reconcile(here, state.events);
  }, [here, pendingHere, state.events, state.synced]);
  const previousStatus = useRef(session?.status);
  useEffect(() => {
    if (previousStatus.current !== session?.status && (session?.status === 'failed' || session?.status === 'stopped')) pendingOutbox.interrupt(here);
    previousStatus.current = session?.status;
  }, [session?.status, here]);
  const discard = pendingOutbox.discard;
  const outbox = useMemo<Outbox>(
    () => ({
      discard,
      add: (text, recordText, receiptId, fork, auto) => {
        if (!auto) onJumped?.();
        setChangesOnly(false);
        setSendRevision(n => n + 1);
        return pendingOutbox.add(here, text, recordText, eventsRef.current, receiptId, fork);
      },
      sent: (id, key) => {
        pendingOutbox.sent(id, key);
        state.refresh();
      },
      receipt: id => {
        const p = pendingOutbox.get().find(p => p.id === id);
        return p?.receipt ? { id: p.receipt, at: p.at, text: p.text, cursor: p.cursor } : undefined;
      },
      uncertain: pendingOutbox.uncertain,
      interrupt: () => pendingOutbox.interrupt(here),
      failed: pendingOutbox.failed,
    }),
    [here, state.refresh, discard, onJumped],
  );
  const retry = useCallback((id: number) => {
    onJumped?.();
    setChangesOnly(false);
    setSendRevision(n => n + 1);
    const p = pendingOutbox.get().find(p => p.id === id);
    if (p?.state === 'unconfirmed' || p?.copy) toComposer(p.recordText || p.text, 'append', p.fork && !p.resolved);
    else pendingOutbox.retry(id, eventsRef.current);
  }, [toComposer, onJumped]);
  // The running turn's clock: the last user message, or when this client saw the turn start.
  const [runningSince, setRunningSince] = useState<number | null>(null);
  const seenStatus = useRef(session?.status);
  useEffect(() => {
    const before = seenStatus.current;
    seenStatus.current = session?.status;
    if (session?.status !== 'running') setRunningSince(null);
    else if (before !== undefined && before !== 'running') setRunningSince(Date.now());
  }, [session?.status]);
  const userAt = useMemo(() => lastUserAt(state.events, pendingHere), [state.events, pendingHere]);
  const turnStart = useMemo(() => session?.status === 'running'
    ? turnStartedAt({ userAt, runningSince, sessionStart: session.started_at, now: Date.now() }) : null,
  [session?.status, session?.started_at, userAt, runningSince]);
  // Claude Code hook requests of this session (listed by the approvals bar) are answered here.
  const approvals = useSyncExternalStore(approvalList.subscribe, approvalList.get, approvalList.get);
  const hookAsks = useMemo(() => phone || !session ? [] : hookAsksFor(approvals, paneRef.provider, paneRef.id),
    [approvals, phone, Boolean(session), paneRef.provider, paneRef.id]);
  const undoAvailable = useUndoAvailable(
    { provider: paneRef.provider, id: paneRef.id, cwd: session?.cwd ?? null },
    Boolean(session) && hasTranscript && !phone,
    rewindRevision,
  );
  const n = index + 1;
  // Off the board (trashed, or past the board window): a remembered title, never the raw id.
  const title = session ? `${session.title || t('sidebar.untitled')} · ${folderOf(session)}`
    : meta[here]?.title || meta[here]?.archiveTitle || t('sidebar.untitled');
  // A log or comments can arrive after the pane moved on: not for another session's message.
  const shownHere = useRef(here);
  shownHere.current = here;
  const onReviewInsert = useCallback((text: string) => { if (shownHere.current === here) toComposer(text, 'append'); }, [here, toComposer]);
  const focusHere = () => onFocus(index);
  const fileDrop = useRef<{ enabled: boolean; add: (files: File[], directory: boolean) => void }>(null);
  const [fileOver, setFileOver] = useState(false);
  // A failed Claude sign-in in the transcript offers this folder's terminal to log in again.
  const canTerminal = Boolean(session) && !phone;
  const authHelp = useMemo<AuthHelp>(() => ({
    provider: paneRef.provider,
    id: phone ? undefined : paneRef.id,
    openTerminal: canTerminal ? () => setTerminal(true) : undefined,
  }), [paneRef.provider, paneRef.id, phone, canTerminal, setTerminal]);

  const childWork = (session?.subagent_counts.running ?? 0) > 0;
  const rootRunning = liveRunning || (session?.root_status ?? session?.status) === 'running';
  const blockReason = handoffBlockReason({
    needsInput: session?.status === 'needs', pendingMessages: inFlightMessages(pendingHere),
    childRunning: childWork, running: rootRunning || Boolean(!session?.managed && state.activeRun),
  });
  const handoffBlocked = blockReason ? t(blockReason) : undefined;
  const handoff = !phone && session && onHandoff ? async (target: BoardProvider, asked?: string[]) => {
    // Every way here was confirmed by the user, with the queued items `asked` (all, for a
    // `/handoff` that waited behind them).
    confirmQueued(sessionKey(paneRef), target, asked);
    const link = await api.switchConversation(paneRef, target);
    if (link.pending) throw new Error(t('handover.pending'));
    // What was queued, noted or being written here goes on in the new session (the source is hidden),
    // whichever way the handoff was started (composer, its queue, or the pane menu). What
    // cannot move yet follows from the new session's pane.
    await carryOver(paneRef, link.to, session.cwd);
    onHandoff(link);
    onSwitch(link.to);
    refreshBoard();
    return link.to;
  } : undefined;
  return (
    <AuthHelpContext.Provider value={authHelp}>
    <section ref={observePane}
      className={`pane${focused ? ' focused' : ''}${fileOver ? ' file-over' : ''}`}
      onDragOver={e => {
        if (!Array.from(e.dataTransfer.types).includes('Files') || !e.currentTarget.contains(e.target as Node)) return;
        e.preventDefault();
        const enabled = Boolean(fileDrop.current?.enabled);
        e.dataTransfer.dropEffect = enabled ? 'copy' : 'none';
        if (fileOver !== enabled) setFileOver(enabled);
      }}
      onDragLeave={e => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setFileOver(false);
      }}
      onDrop={e => {
        if (!Array.from(e.dataTransfer.types).includes('Files') || !e.currentTarget.contains(e.target as Node)) return;
        e.preventDefault();
        setFileOver(false);
        if (!fileDrop.current?.enabled) return;
        const items = Array.from(e.dataTransfer.items ?? []).filter(item => item.kind === 'file');
        const files: File[] = [];
        let directory = false;
        for (const item of items) {
          if (item.webkitGetAsEntry?.()?.isDirectory) directory = true;
          else { const file = item.getAsFile(); if (file) files.push(file); }
        }
        focusHere();
        fileDrop.current.add(files.length || directory ? files : Array.from(e.dataTransfer.files), directory);
      }}
      aria-label={t('pane.label', { n })}
      aria-current={focused && count > 1 ? 'true' : undefined}
      data-pane={index}
      data-pane-key={here}
      style={style}
      tabIndex={-1}
      onMouseDownCapture={focused ? undefined : focusHere}
      onFocusCapture={focused ? undefined : focusHere}
    >
      <PaneHeader
        paneRef={paneRef} session={session} getSessions={getSessions} onSwitch={onSwitch}
        onRename={name => update(here, { title: name })}
        handoffBlocked={handoffBlocked} handoff={handoff}
        title={title} n={n} hasTranscript={hasTranscript} archive={archive} onBack={onBack}
        onDragHead={moves && !onBack ? (e) => moves.onDragHead(index, e) : undefined}
        onMove={moves && (canMoveLeft || canMoveRight) ? (dir) => moves.onMove(index, dir) : undefined}
        canMoveLeft={canMoveLeft} canMoveRight={canMoveRight}
        changesOnly={changesOnly} review={review} terminal={terminal}
        onToggleChanges={() => setChangesOnly(v => !v)} onToggleReview={() => setReview(v => !v)}
        onToggleTerminal={() => setTerminal(!terminal)} onClose={showClose ? () => onClose(index) : undefined}
        turnStartedAt={turnStart}
        onUndoRestore={session && undoAvailable && !phone ? { disabled: Boolean(handoffBlocked), onSelect: () => setRewindTarget(null) } : undefined}
      />

      {session && hasTranscript && <ReturnRecap session={session} state={state} feed={feed}
        reading={reading && visible && phoneActive && phoneReady} onReveal={revealRecap} />}
      {session?.limit && !phoneMode() && <LimitBanner session={session} onSwitch={onSwitch} />}
      {session ? (
        <>
          {!hasTranscript ? (
            <div className="tx-wrap"><StateCard title={t('pane.phoneTranscriptUnavailable')} /></div>
          ) : (<>
            {review && (
              <Suspense fallback={<div className="tx-wrap"><Skeleton lines={3} /></div>}>
                <ReviewPanel key={here} pane={paneRef} title={title} onInsert={onReviewInsert} session={session} events={state.events} running={liveRunning || session.status === 'running' || session.status === 'needs'}
                  notes={reviewNotes} onNotes={setReviewNotes} draft={draft} />
              </Suspense>
            )}
            {/* Kept mounted under the review, so the reader's place survives it. */}
            <div style={{ display: review ? 'none' : 'contents' }}>
            <Transcript
              state={displayState} history={history}
              jumpTo={jumpHere} onJumped={onJumped}
              reveal={recapTarget}
              live={rootRunning}
              changesOnly={changesOnly}
              pending={pendingHere}
              sendRevision={sendRevision}
              feed={feed}
              reconnect={reconnect}
              onRetry={retry}
              onDiscard={discard}
              rewind={phoneMode() || handoffBlocked ? undefined : onRewind}
              chapters={chapters}
              onChapter={saveChapter}
              fork={!phone && session.provider !== 'antigravity' && !handoffBlocked ? onRewind : undefined}
              prompt={session.status === 'needs' ? undefined : promptActions}
              provider={paneRef.provider}
            />
            </div>
          </>)}
          {rewindTarget !== undefined && <RewindDialog session={session} target={rewindTarget} messages={rewindMessages}
            onClose={() => { setRewindTarget(undefined); setRewindRevision((n) => n + 1); }}
            onBranch={(id) => { setRewindTarget(undefined); if (rewindTarget?.after) onOpenBranch({ provider: session.provider, id }); else onSwitch({ provider: session.provider, id }); }} />}
          {hookAsks.length > 0 && <div className="pane-hook-asks">
            <PaneAsks asks={hookAsks} onFailure={() => undefined} />
          </div>}
          {requestNavigation}
          <SessionComposer fileDrop={fileDrop} events={state.events} handoff={handoff} handoffBlocked={handoffBlocked} queueReady={boardReady && !state.error && phoneReady} onPanel={panel => { if (panel === 'review') setReview(true); else setTerminal(true); }}
            onNative={(command, queued) => {
              setLaunchNative(true);
              setTerminal(true);
              if (queued) return new Promise<void>((sent, reject) => {
                setNative({ command, sent, closed: () => reject(new Error(t('terminal.closed'))) });
              });
              setNative({ command });
            }} onAgent={onAgent} phoneActive={phoneActive} phoneReady={phoneReady} session={session} activeRun={state.activeRun} title={title} outbox={outbox} onSwitch={onSwitch} insert={insert} getHistory={getHistory} feed={feed} refreshBoard={refreshBoard} />
          {terminal && !phoneMode() && (
            <TerminalDrawer key={launchNative ? "native" : "shell"} pane={paneRef} launchNative={launchNative}
              native={native?.command} queued={Boolean(native?.sent)} onNativeSent={() => { native?.sent?.(); setNative(null); }}
              onNativeGone={() => {
                if (native && !native.sent) toComposer(native.command, 'append');
                setNative(null);
              }}
              onCollapse={ended => { if (ended) setNative(null); setTerminal(false); }} />
          )}
        </>
      ) : archive && (recovering || recoveredReply || !(state.error instanceof ApiError && state.error.status === 404)) ? (
        <Transcript state={displayState} history={history} jumpTo={jumpHere} onJumped={onJumped} feed={feed} reconnect={reconnect} live={liveRunning} changesOnly={changesOnly}
          pending={pendingHere} sendRevision={sendRevision} onRetry={retry} onDiscard={discard} chapters={chapters} onChapter={saveChapter} provider={paneRef.provider} />
      ) : (
        <div className="pane-missing">
          {boardReady || (archive && state.error instanceof ApiError && state.error.status === 404) ? (
            <StateCard title={t('pane.missingTitle')} body={t(phone && settings.privacy.localSessionsOnly ? 'phoneApp.notShared' : gone && leftArchive ? 'pane.archivedGone' : unreachable ? 'pane.unreachable' : 'pane.missingBody')} action={{ label: t('pane.close', { n }), onClick: () => onClose(index) }} />
          ) : (
            <Loading />
          )}
        </div>
      )}
    </section>
    </AuthHelpContext.Provider>
  );
}

export type { ComposerInsert } from './SessionComposer';
