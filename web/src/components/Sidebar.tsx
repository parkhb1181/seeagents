import { IconButton, InlineError, EmptyState, Button } from './common';
import { memo, useDeferredValue, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent, type RefObject } from 'react';
import { CornerDownLeft, Eye, EyeOff, Folder, GitBranch, PanelLeft, Pin, Search } from 'lucide-react';
import { useT } from '../i18n';
import { expressionFor, groupByProject, isUnseen, sessionKey } from '../lib/status';
import { useBoard, useSessionMeta } from '../state/app';
import { api } from '../api';
import { phoneMode } from '../lib/phone';
import type { BoardSession, PaneRef, SessionMeta } from '../types';
import { PastSessions } from './History';
import { SidebarNav, seedSearch, type LibraryView } from './LibraryNav';
import { WorktreesDialog } from './Worktrees';
import { Mark, Skeleton, StatusDot, Wordmark, ConfirmDialog } from './ui';
import { SidebarFoot } from './SidebarFoot';
import type { SplitSide } from '../lib/layout';
import { SessionRow, type RowActions } from './SessionRow';
import { usePinnedDrag } from './usePinnedDrag';

const SUBS_OPEN_KEY = 'seeagents.sidebar.subsOpen';

function readSubsOpen(): Set<string> {
  try {
    const raw = JSON.parse(localStorage.getItem(SUBS_OPEN_KEY) ?? '[]') as unknown;
    return new Set(Array.isArray(raw) ? raw.filter((k): k is string => typeof k === 'string') : []);
  } catch {
    return new Set();
  }
}

const NO_META: SessionMeta = {};

export const Sidebar = memo(function Sidebar({
  open, narrow, stack = false, active = true, canCreate = true,
  onToggle,
  sessions,
  loading,
  paneNumbers,
  focusedKey,
  focusNo,
  canSplit,
  hiddenDone,
  searchRef,
  onOpen,
  onOpenNew,
  onOpenWindow,
  onDragStart,
  libraryView,
  onNewSession,
  onPalette,
  onLibrary,
}: {
  open: boolean;
  narrow: boolean;
  stack?: boolean;
  active?: boolean;
  canCreate?: boolean;
  onToggle: () => void;
  sessions: BoardSession[];
  loading: boolean;
  /** session key → 1-based pane number, for the sessions currently open. */
  paneNumbers: Map<string, number>;
  focusedKey: string | null;
  focusNo: number;
  canSplit: boolean;
  hiddenDone: number;
  searchRef: RefObject<HTMLInputElement | null>;
  onOpen: (ref: PaneRef) => void;
  onOpenNew: (ref: PaneRef, side?: SplitSide) => void;
  onOpenWindow: (ref: PaneRef) => void;
  onDragStart: (session: BoardSession, e: ReactMouseEvent) => void;
  /** The library page open in the main area, if any. */
  libraryView: LibraryView | null;
  onNewSession: () => void;
  onPalette: () => void;
  onLibrary: (view: LibraryView) => void;
}) {
  const { t } = useT();
  const [query, setQuery] = useState('');
  const [worktreeCwd, setWorktreeCwd] = useState<string | null>(null);
  const [menuFor, setMenuFor] = useState<string | null>(null);
  const { meta, update, baseline } = useSessionMeta();
  const onPhone = phoneMode() || stack;
  const board = useBoard();
  const deferredQuery = useDeferredValue(query);
  const { groups, archived } = useMemo(() => groupByProject(sessions, meta, deferredQuery), [sessions, meta, deferredQuery]);
  const [closed, setClosed] = useState<Set<string>>(() => new Set());
  const [showArchived, setShowArchived] = useState(false);
  const [renaming, setRenaming] = useState<string | null>(null);
  const [trashing, setTrashing] = useState<BoardSession | null>(null);
  const [trashError, setTrashError] = useState<string | null>(null);
  const [subsOpen, setSubsOpen] = useState<Set<string>>(readSubsOpen);
  const toggleGroup = (key: string) =>
    setClosed((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  const confirmTrash = () => {
    if (!trashing) return;
    api.trashSession(trashing.provider, trashing.id).then(
      () => {
        setTrashing(null);
        setTrashError(null);
        board.refresh();
      },
      (e: unknown) => setTrashError(e instanceof Error ? e.message : String(e)),
    );
  };
  const boardKeys = useMemo(() => new Set(sessions.map(sessionKey)), [sessions]);
  const archivedHistoryKeys = useMemo(() => Object.keys(meta).filter(key => meta[key]?.archived && !boardKeys.has(key)), [meta, boardKeys]);
  const hiddenCount = archived.length + archivedHistoryKeys.length;
  const historyHide = useMemo(() => showArchived ? boardKeys : new Set([...boardKeys, ...archivedHistoryKeys]), [boardKeys, archivedHistoryKeys, showArchived]);
  const expression = useMemo(() => expressionFor(sessions), [sessions]);
  const trimmed = query.trim();
  // The box filters the list; Enter searches inside the conversations (library search).
  const searchConversations = () => {
    if (trimmed.length < 2) return;
    seedSearch(trimmed);
    if (libraryView !== 'search') onLibrary('search');
  };

  const toggleRef = useRef<HTMLButtonElement>(null);
  const lastOpen = useRef(open);
  useLayoutEffect(() => {
    const covered = narrow && open && (document.activeElement === document.body || document.activeElement?.closest('main[inert]'));
    if (!stack && (covered || open !== lastOpen.current)) toggleRef.current?.focus({ preventScroll: true });
    lastOpen.current = open;
  }, [open, narrow, stack]);

  const toggle = (
    <IconButton
      label={t('nav.toggleSidebar')}
      ref={toggleRef}
      aria-expanded={open}
      onClick={onToggle}
    >
      <PanelLeft size={16} aria-hidden="true" />
    </IconButton>
  );

  const pinned = groups[0]?.key === 'pinned' ? groups[0].sessions : [];
  const { dragKey, drop, start, movePin } = usePinnedDrag(pinned, sessions, meta, update);

  // Pointer resting on a row: its events are read ahead, so opening it paints at once.
  const hoverTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(hoverTimer.current), []);
  const actions = useMemo<RowActions>(
    () => ({
      open: (ref) => {
        update(`${ref.provider}:${ref.id}`, { unread: false, seenAt: new Date().toISOString() });
        onOpen(ref);
      },
      openNew: onOpenNew,
      movePin,
      openWindow: onOpenWindow,
      dragStart: (session, e) => {
        onDragStart(session, e);
        start(session, e);
      },
      rename: setRenaming,
      menu: setMenuFor,
      update,
      trash: setTrashing,
      hover: (ref) => {
        clearTimeout(hoverTimer.current);
        if (ref && !onPhone && !stack) hoverTimer.current = setTimeout(() => { void import('./sessionEvents').then(m => m.prefetchSessionEvents(ref)); }, 150);
      },
      toggleSubs: (key) =>
        setSubsOpen((prev) => {
          const next = new Set(prev);
          if (next.has(key)) next.delete(key);
          else next.add(key);
          try {
            localStorage.setItem(SUBS_OPEN_KEY, JSON.stringify([...next]));
          } catch {
            /* Storage may be unavailable; the choice still holds for this page. */
          }
          return next;
        }),
    }),
    [update, onOpen, onOpenNew, onOpenWindow, onDragStart, start, movePin, onPhone, stack],
  );

  const renderRow = (s: BoardSession, pinZone = false) => {
    const key = sessionKey(s);
    const m = meta[key] ?? NO_META;
    const paneNo = paneNumbers.get(key);
    const menuOpen = menuFor === key;
    return (
      <SessionRow
        key={key}
        s={s}
        m={m}
        unseen={isUnseen(s, m, baseline)}
        current={key === focusedKey}
        paneNo={paneNumbers.size > 1 ? paneNo : undefined}
        renaming={renaming === key}
        menuOpen={menuOpen}
        focusNo={menuOpen ? focusNo : 0}
        canSplit={!stack && menuOpen ? canSplit || paneNo !== undefined : false}
        stack={stack}
        splitBelow={!stack && onPhone && Boolean(focusedKey) && key !== focusedKey}
        pinZone={pinZone}
        directionalSplit={!stack && menuOpen && !onPhone && Boolean(focusedKey) && key !== focusedKey}
        canMoveUp={pinZone && menuOpen && pinned[0] !== s}
        canMoveDown={pinZone && menuOpen && pinned.at(-1) !== s}
        dropBefore={pinZone && drop?.kind === 'pin' && drop.before === key && dragKey !== key}
        dragging={dragKey === key}
        subsOpen={subsOpen.has(key)}
        actions={actions}
      />
    );
  };

  const foot = <SidebarFoot compact={!open} usageOn={libraryView === 'usage'} onUsage={() => onLibrary('usage')} />;

  if (!open) {
    return (
      <nav className="side-rail" aria-label={t('sidebar.label')}>
        {toggle}
        <a href="#/" className="rail-mark" aria-label={t('nav.workspace')}>
          <Mark size={24} expression={expression} />
        </a>
        <span className="grow" />
        {foot}
      </nav>
    );
  }

  const showPinZone = pinned.length > 0 || (dragKey !== null && !meta[dragKey]?.pinned);
  return (
    <nav className="sidebar" aria-label={t('sidebar.label')} hidden={!active} inert={!active}>
      <div className="sidebar-head">
        <a href="#/" className="brand" aria-label={t('nav.workspace')}>
          <Mark size={22} expression={expression} />
          <Wordmark />
        </a>
        <span className="grow" />
        {!stack && toggle}
      </div>
      {(onPhone || stack) && <Button type="button" small disabled={!canCreate} onClick={onNewSession}>{t('library.newSession')}</Button>}
      {!onPhone && !stack && <SidebarNav active={libraryView} onNew={onNewSession} onView={onLibrary} onPalette={onPalette} />}
      <div className="search">
        <Search size={14} aria-hidden="true" />
        <input
          ref={searchRef}
          type="search"
          value={query}
          placeholder={t('sidebar.search')}
          aria-label={t('sidebar.search')}
          aria-keyshortcuts="Control+K"
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
            if (e.key === 'Escape' && query) {
              e.stopPropagation();
              setQuery('');
            } else if (e.key === 'Enter' && !onPhone && !stack) {
              e.preventDefault();
              searchConversations();
            }
          }}
        />
        {!stack && <kbd aria-hidden="true">Ctrl K</kbd>}
      </div>
      {!onPhone && !stack && trimmed.length >= 2 && (
        <button type="button" className="search-all" onClick={searchConversations}>
          <Search size={13} aria-hidden="true" />
          <span className="search-all-text">{t('sidebar.searchAll', { q: trimmed })}</span>
          <CornerDownLeft size={12} aria-hidden="true" />
        </button>
      )}

      <div className={`sidebar-scroll${dragKey ? ' is-dragging' : ''}`}>
        {loading && sessions.length === 0 && <Skeleton lines={6} />}
        {!loading && sessions.length === 0 && <EmptyState className="muted small sidebar-empty">{t('sidebar.empty')}</EmptyState>}
        {sessions.length > 0 && groups.length === 0 && trimmed !== '' && (
          <EmptyState className="muted small sidebar-empty">{t('sidebar.noMatch', { q: trimmed })}</EmptyState>
        )}
        {showPinZone && (
          <section className={`group group-pinned${drop?.kind === 'pin' ? ' drop-on' : ''}`} data-drop="pin">
            <h2>
              <span className="group-head">
                <Pin size={12} aria-hidden="true" />
                <span className="group-title">{t('sidebar.pinned')}</span>
              </span>
            </h2>
            {pinned.length > 0 ? (
              <ul>{pinned.map((s) => renderRow(s, true))}</ul>
            ) : (
              <p className="pin-drop-hint">{t('sidebar.pinDrop')}</p>
            )}
          </section>
        )}
        <div className={`group-list${drop?.kind === 'unpin' ? ' drop-on' : ''}`} data-drop="unpin">
          {groups.map((g) => {
            if (g.key === 'pinned') return null;
            const collapsed = closed.has(g.key) && trimmed === '';
            return (
              <section key={g.key} className="group project-group">
                <h2 className="wt-folder-head">
                  <button type="button" aria-expanded={!collapsed} title={g.sessions[0]?.cwd ?? undefined} onClick={() => toggleGroup(g.key)}>
                    <Folder size={13} aria-hidden="true" />
                    <span className="group-title">{g.title}</span>
                    {(g.top === 'needs' || g.top === 'failed' || g.top === 'running') && <StatusDot status={g.top} size={6} />}
                    <span className="count">{g.sessions.length}</span>
                  </button>
                  {g.sessions[0]?.cwd && <button type="button" className="wt-folder-button" title={t('worktrees.title')} aria-label={t('worktrees.title')} onClick={() => setWorktreeCwd(g.sessions[0].cwd)}><GitBranch size={14} /></button>}
                </h2>
                {!collapsed && <ul>{g.sessions.map((s) => renderRow(s))}</ul>}
              </section>
            );
          })}
        </div>
        {hiddenCount > 0 && (
          <section className="group group-archived">
            <button type="button" className="hidden-toggle" aria-expanded={showArchived} onClick={() => setShowArchived((v) => !v)}>
              {showArchived ? <EyeOff size={13} aria-hidden="true" /> : <Eye size={13} aria-hidden="true" />}
              <span>{showArchived ? t('sidebar.hideHidden') : t('sidebar.showHidden', { n: hiddenCount })}</span>
            </button>
            {showArchived && <ul>{archived.map((s) => renderRow(s))}</ul>}
          </section>
        )}
        {hiddenDone > 0 && <p className="muted small sidebar-empty">{t('sidebar.hiddenDone', { n: hiddenDone })}</p>}
        <PastSessions active={active} query={query} hide={historyHide} paneNumbers={paneNumbers} onOpen={onOpen} onOpenNew={onOpenNew} />
      </div>
      {foot}
      {worktreeCwd && <WorktreesDialog cwd={worktreeCwd} sessions={sessions} onOpen={onOpen} onClose={() => setWorktreeCwd(null)} />}
      {trashing && (
        <ConfirmDialog title={t('sidebar.trashTitle')} onClose={() => setTrashing(null)}
          confirmLabel={t('sidebar.trashConfirm')} onConfirm={confirmTrash}>
          <p>{t(trashing.provider === 'claude' ? 'sidebar.trashClaudeBody' : 'sidebar.trashBody', { title: meta[sessionKey(trashing)]?.title?.trim() || trashing.title || t('sidebar.untitled') })}</p>
          {trashError && (
            <InlineError>
              {t('common.failed', { msg: trashError })}
            </InlineError>
          )}
        </ConfirmDialog>
      )}
    </nav>
  );
});
