import { agentNames, handoffTargets } from '../lib/conversations';
import { exportSessionItem, SessionNameInput } from './SessionMenu';
import { SessionLabel } from './SessionLabel';
import { IconButton } from './common';
import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent as ReactMouseEvent, type RefObject } from 'react';
import { AppWindow, ArrowLeft, ChevronDown, FileDiff, GitCompare, MoreHorizontal, Terminal as TerminalSquare, X } from 'lucide-react';
import { phoneMode } from '../lib/phone';
import { PortLinks } from './PortLinks';
import { useT } from '../i18n';
import { fmtDuration, maskEmails } from '../lib/format';
import { folderOf, sessionKey } from '../lib/status';
import { useSettings } from '../state/app';
import type { BoardSession, PaneRef } from '../types';
import { Menu, type MenuItem } from './Menu';
import { StatusDot } from './ui';
import { copyText, resumeCommand } from '../lib/actions';
import { useFocusWindow, type Notice } from './useFocusWindow';
import { errorText } from '../lib/apiError';
import { waitingIds } from '../lib/sessionQueue';
import { HandoffDialog } from './HandoffDialog';

/** The pane header's ⋯ menu: copy the session's id, resume command, folder and title. */
function paneCopyItems(
  session: BoardSession,
  t: ReturnType<typeof useT>['t'],
  copy: (text: string, done: string) => void,
): MenuItem[] {
  const resume = resumeCommand(session.provider, session.id, session.cwd);
  return [
    { key: 'id', label: t('act.copySessionId'), shortcut: 'i', onSelect: () => copy(session.id, t('act.copiedId')) },
    ...(resume && !phoneMode()
      ? [{ key: 'resume', label: t('act.copyResume'), shortcut: 'r', onSelect: () => copy(resume, t('act.copiedResume')) }]
      : []),
    ...(session.cwd
      ? [{ key: 'cwd', label: t('act.copyFolder'), shortcut: 'f', onSelect: () => copy(session.cwd as string, t('act.copiedFolder')) }]
      : []),
    ...(session.title
      ? [{ key: 'title', label: t('act.copyTitle'), shortcut: 't', onSelect: () => copy(session.title, t('act.copiedTitle')) }]
      : []),
  ];
}

/** Below this header width the secondary buttons move into the ⋯ menu (one line at any width). */
export const PANE_HEAD_COMPACT = 560;
/** Below this the status text hides too (the title button still names it for screen readers). */
export const PANE_HEAD_TIGHT = 340;

export interface PaneViewActions {
  changes: { pressed: boolean; disabled: boolean; onToggle: () => void };
  review: { pressed: boolean; disabled: boolean; onToggle: () => void };
  /** Desktop only. */
  terminal?: { pressed: boolean; disabled: boolean; onToggle: () => void };
  goWindow?: { disabled: boolean; onSelect: () => void };
}

/** The header's secondary buttons as ⋯ menu items, for a pane too narrow to show them. */
export function paneViewItems(actions: PaneViewActions, t: ReturnType<typeof useT>['t']): MenuItem[] {
  const { changes, review, terminal, goWindow } = actions;
  return [
    { key: 'changes', label: t('pane.changes'), current: changes.pressed, disabled: changes.disabled, onSelect: changes.onToggle },
    { key: 'review', label: t('review.title'), current: review.pressed, disabled: review.disabled, onSelect: review.onToggle },
    ...(terminal ? [{ key: 'terminal', label: t('terminal.toggle'), current: terminal.pressed, disabled: terminal.disabled, onSelect: terminal.onToggle }] : []),
    ...(goWindow ? [{ key: 'window', label: t('pane.goWindow'), disabled: goWindow.disabled, onSelect: goWindow.onSelect }] : []),
  ];
}

/** The element's width, kept current (no ResizeObserver, e.g. tests: Infinity). */
function useWidth(ref: RefObject<HTMLElement | null>): number {
  const [width, setWidth] = useState(Infinity);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const measure = () => setWidth(el.getBoundingClientRect().width);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [ref]);
  return width;
}

/** The elapsed display is the sole consumer of the running turn's clock.
 * Keep it ticking without waking the composer and transcript on every poll.
 * `startedAt`: the current turn's start (ms); unknown hides the clock rather than show the session's age. */
export function RunningElapsed({ startedAt }: { startedAt: number | null }) {
  const { lang } = useT();
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (startedAt === null) return;
    const tick = () => { if (!document.hidden) setNow(Date.now()); };
    tick();
    const id = setInterval(tick, 1000);
    document.addEventListener('visibilitychange', tick);
    return () => { clearInterval(id); document.removeEventListener('visibilitychange', tick); };
  }, [startedAt]);
  if (startedAt === null) return null;
  // Fixed-width digits and a minimum width, so the ticking clock does not jiggle the header.
  return <> · <span className="run-elapsed">{fmtDuration(Math.max(0, (now - startedAt) / 1000), lang)}</span></>;
}

interface PaneHeaderProps {
  paneRef: PaneRef;
  session: BoardSession | undefined;
  getSessions: () => BoardSession[];
  handoff?: (target: PaneRef['provider'], asked?: string[]) => Promise<unknown>;
  handoffBlocked?: string;
  onSwitch: (ref: PaneRef) => void;
  onRename: (name: string) => void;
  title: string;
  n: number;
  hasTranscript: boolean;
  archive: boolean;
  changesOnly: boolean;
  review: boolean;
  terminal: boolean;
  onToggleChanges: () => void;
  onToggleReview: () => void;
  onToggleTerminal: () => void;
  onClose?: () => void;
  onBack?: () => void;
  /** Mouse down on the header (not on a control): may start dragging the pane. */
  onDragHead?: (e: ReactMouseEvent) => void;
  /** Trade places with the pane a column to the left (-1) or right (1). */
  onMove?: (dir: -1 | 1) => void;
  canMoveLeft?: boolean;
  canMoveRight?: boolean;
  /** Start (ms) of the running turn; null hides the clock. */
  turnStartedAt?: number | null;
  /** A file restore of this session can be undone (opens the rewind dialog's undo). */
  onUndoRestore?: { disabled: boolean; onSelect: () => void };
}

/** Controls in the header keep their own clicks; the title button and the bare header drag. */
export function startsHeaderDrag(target: EventTarget | null): boolean {
  const el = target instanceof Element ? target : null;
  if (!el) return false;
  const control = el.closest('button, a, input, select, textarea, [role="menu"], [role="menuitem"]');
  return !control || control.classList.contains('pane-title');
}

export function PaneHeader({
  paneRef, session, getSessions, onSwitch, onRename, handoff, handoffBlocked, title, n, hasTranscript, archive,
  changesOnly, review, terminal, onToggleChanges, onToggleReview, onToggleTerminal, onClose, onBack,
  onDragHead, onMove, canMoveLeft = false, canMoveRight = false, turnStartedAt = null, onUndoRestore,
}: PaneHeaderProps) {
  const { t } = useT();
  const { settings: { privacy, providers } } = useSettings();
  const hideEmails = privacy.mask || privacy.redactSecrets;
  const name = session ? session.title || t('sidebar.untitled') : title;
  const path = session ? maskEmails(session.cwd || folderOf(session), hideEmails) : undefined;
  const mobile = phoneMode() || Boolean(onBack);
  const [menu, setMenu] = useState(false);
  const [renameFrom, setRenameFrom] = useState<string | null>(null);
  const clickTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(clickTimer.current), [paneRef.id, paneRef.provider]);
  const beginRename = () => {
    clearTimeout(clickTimer.current);
    setMenu(false);
    setRenameFrom(session ? session.title : title);
  };
  const switching = useRef(false);
  const [changing, setChanging] = useState(false);
  const [handingOff, setHandingOff] = useState<{ target: PaneRef['provider']; asked: string[] } | null>(null);
  const [more, setMore] = useState(false);
  const [notice, setNotice] = useState<Notice>(null);
  const focusWindow = useFocusWindow(session, setNotice);
  const head = useRef<HTMLElement>(null);
  const width = useWidth(head);
  const compact = width < PANE_HEAD_COMPACT && !mobile;
  const viewActions: PaneViewActions = {
    changes: { pressed: changesOnly, disabled: !hasTranscript || (!session && !archive), onToggle: onToggleChanges },
    review: { pressed: review, disabled: !hasTranscript || !session, onToggle: onToggleReview },
    ...(!mobile ? {
      terminal: { pressed: terminal, disabled: !session, onToggle: onToggleTerminal },
      goWindow: { disabled: !session, onSelect: focusWindow },
    } : {}),
  };
  const copyItems = session ? paneCopyItems(session, t, (text, done) =>
    copyText(text).then(
      () => setNotice({ tone: 'ok', text: done }),
      () => setNotice({ tone: 'error', text: t('act.copyFailed') }),
    ),
  ) : [];
  const viewItems = compact ? paneViewItems(viewActions, t) : [];
  const moreItems = [{ key: 'rename', label: t('sidebar.rename'), onSelect: beginRename }, ...viewItems, ...copyItems.map((item, i) => (i === 0 && viewItems.length ? { ...item, separator: true } : item))];
  if (!mobile && hasTranscript) {
    moreItems.push(exportSessionItem(t, paneRef, text => setNotice({ tone: 'error', text })));
  }
  if (handoff) {
    const targets = handoffTargets(paneRef.provider, providers);
    for (const target of targets) {
      moreItems.push({ key: 'handoff-' + target, label: t('handover.switch', { name: agentNames[target] }),
        heading: target === targets[0] ? handoffBlocked : undefined,
        disabled: changing || Boolean(handoffBlocked), onSelect: () => {
          if (!switching.current && session) setHandingOff({ target, asked: waitingIds(sessionKey(session)) });
        } });
    }
  }
  const confirmHandoff = () => {
    const asked = handingOff;
    setHandingOff(null);
    if (!asked || !handoff || switching.current) return;
    // A turn may have started while the dialog was open.
    if (handoffBlocked) return setNotice({ tone: 'error', text: handoffBlocked });
    switching.current = true;
    setChanging(true);
    void handoff(asked.target, asked.asked).catch(error => setNotice({ tone: 'error', text: errorText(t, error) }))
      .finally(() => { switching.current = false; setChanging(false); });
  };
  if (onUndoRestore) {
    moreItems.push({ key: 'undo-restore', label: t('rewind.undo'), separator: true, disabled: onUndoRestore.disabled, onSelect: onUndoRestore.onSelect });
  }
  if (onMove) {
    moreItems.push(
      { key: 'move-left', label: t('pane.moveLeft'), separator: moreItems.length > 0, disabled: !canMoveLeft, onSelect: () => onMove(-1) },
      { key: 'move-right', label: t('pane.moveRight'), disabled: !canMoveRight, onSelect: () => onMove(1) },
    );
  }
  useEffect(() => {
    if (!notice) return;
    const id = setTimeout(() => setNotice(null), 4000);
    return () => clearTimeout(id);
  }, [notice]);

  return (
    <>
      <header
        className={`pane-head${compact ? ' compact' : ''}${width < PANE_HEAD_TIGHT ? ' tight' : ''}`}
        ref={head}
        data-draggable={onDragHead ? '' : undefined}
        onMouseDown={onDragHead ? (e) => { if (e.button === 0 && startsHeaderDrag(e.target)) onDragHead(e); } : undefined}
      >
        {onBack && <IconButton className="phone-back" label={t('phoneApp.sessions')} onClick={onBack}><ArrowLeft size={20} aria-hidden="true" /></IconButton>}
        <div className="pane-title-wrap">
          {renameFrom !== null ? <SessionNameInput name={renameFrom} onSave={onRename} onClose={() => setRenameFrom(null)} /> : <button
            type="button"
            className="pane-title"
            aria-haspopup="menu"
            aria-expanded={menu}
            title={path ? `${maskEmails(name, hideEmails)} · ${path}` : maskEmails(name, hideEmails)}
            aria-description={path}
            aria-keyshortcuts="F2"
            onDoubleClick={beginRename}
            onKeyDown={event => {
              if (event.key === 'F2') { event.preventDefault(); beginRename(); }
            }}
            onClick={event => {
              clearTimeout(clickTimer.current);
              if (event.detail === 0 || mobile) setMenu(v => !v);
              else if (event.detail === 1) clickTimer.current = setTimeout(() => setMenu(v => !v), 280);
            }}
          >
            {session && <StatusDot status={session.status} researching={session.researching} />}
            <SessionLabel title={maskEmails(name, hideEmails)} className="pane-title-text" />
            {session && <span className="sr-only">{t(`status.${session.status}`)}</span>}
            <ChevronDown size={14} aria-hidden="true" />
            <span className="sr-only">{t('pane.switch')}</span>
          </button>}
          {menu && (
            <Menu
              label={t('pane.switch')}
              onClose={() => setMenu(false)}
              items={getSessions().map((s) => ({
                key: sessionKey(s),
                current: sessionKey(s) === sessionKey(paneRef),
                onSelect: () => onSwitch({ provider: s.provider, id: s.id }),
                label: (
                  <>
                    <StatusDot status={s.status} />
                    <SessionLabel title={maskEmails(s.title || t('sidebar.untitled'), hideEmails)} project={maskEmails(folderOf(s), hideEmails)} />
                    <span className="muted small">{t(`status.${s.status}`)}</span>
                  </>
                ),
              }))}
            />
          )}
        </div>
        {session && !mobile && width >= PANE_HEAD_TIGHT && <PortLinks cwd={session.cwd} compact={compact} />}
        {session && (
          <span className={`pane-status st-${session.status}`}>
            {session.root_status && session.status === 'running' && session.root_status !== 'running'
              ? t('status.childWork', { status: t(`status.${session.root_status}`), n: session.subagent_counts.running })
              : t(`status.${session.status}`)}
            {session.status === 'running' && <RunningElapsed startedAt={turnStartedAt} />}
          </span>
        )}
        {!compact && (
          <>
            <IconButton
              label={t('pane.changes')}
              aria-pressed={changesOnly}
              disabled={viewActions.changes.disabled}
              onClick={onToggleChanges}
            >
              <FileDiff size={16} aria-hidden="true" />
            </IconButton>
            <IconButton
              label={t('review.title')}
              aria-pressed={review}
              disabled={viewActions.review.disabled}
              onClick={onToggleReview}
            >
              <GitCompare size={16} aria-hidden="true" />
            </IconButton>
            {!mobile && (
              <IconButton
                label={t('terminal.toggle')}
                aria-pressed={terminal}
                aria-expanded={terminal}
                disabled={!session}
                onClick={onToggleTerminal}
              >
                <TerminalSquare size={16} aria-hidden="true" />
              </IconButton>
            )}
            {!mobile && (
              <IconButton label={t('pane.goWindow')} disabled={!session} onClick={focusWindow}>
                <AppWindow size={16} aria-hidden="true" />
              </IconButton>
            )}
          </>
        )}
        {moreItems.length > 0 && (
          <div className="pane-more">
            <IconButton
              label={t('pane.more')}
              aria-haspopup="menu"
              aria-expanded={more}
              onClick={() => setMore((v) => !v)}
            >
              <MoreHorizontal size={16} aria-hidden="true" />
            </IconButton>
            {more && (
              <Menu
                label={t('pane.more')}
                align="right"
                onClose={() => setMore(false)}
                items={moreItems}
              />
            )}
          </div>
        )}
        {onClose && (
          <IconButton label={t('pane.close', { n })} onClick={onClose}>
            <X size={16} aria-hidden="true" />
          </IconButton>
        )}
      </header>
      {handingOff && session && <HandoffDialog session={session} target={handingOff.target} busy={false}
        waiting={handingOff.asked.length}
        onConfirm={confirmHandoff} onClose={() => setHandingOff(null)} />}
      {/* Over the top of the conversation, not above it: a passing notice must not push it down. */}
      {(changing || notice) && <div className="pane-overlay pane-overlay-notice"><div>
        {changing && <p className="pane-notice" role="status">{t('handover.pending')}</p>}
        {notice && (
          <p className={`pane-notice${notice.tone === 'error' ? ' inline-error' : ''}`} role="status">
            {notice.text}
          </p>
        )}
      </div></div>}
    </>
  );
}
