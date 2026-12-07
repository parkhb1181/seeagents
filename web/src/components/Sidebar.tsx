import { IconButton, InlineError, EmptyState, Button } from './common';
import { memo, useCallback, useDeferredValue, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent, type RefObject } from 'react';
import { Archive, ChevronRight, CornerDownLeft, Folder, GitBranch, MoreHorizontal, PanelLeft, Pin, Search } from 'lucide-react';
import { useT } from '../i18n';
import { expressionFor, groupByProject, isUnseen, sessionKey } from '../lib/status';
import { useBoard, useSessionMeta } from '../state/app';
import { api } from '../api';
import { phoneMode } from '../lib/phone';
import type { BoardSession, BoardProvider, PaneRef, SessionMeta } from '../types';
import { HistorySessionRow, PastSessions } from './History';
import { Menu } from './Menu';
import { useSessionContextMenu, type MenuAnchor } from './useSessionContextMenu';
import { archiveMany, finishedToArchive, selectSession } from '../lib/archive';
import { SidebarNav, seedSearch, type LibraryView } from './LibraryNav';
import { WorktreesDialog } from './Worktrees';
import { Mark, Skeleton, StatusDot, Wordmark, ConfirmDialog, Dialog } from './ui';
import { AgentsButton, type OpenAgent } from './AgentsButton';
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
  accountsOpen = false,
  onNewSession,
  onPalette,
  onAgent,
  onRequest,
  onLibrary,
  onTrashed,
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
  accountsOpen?: boolean;
  onNewSession: () => void;
  onPalette: () => void;
  onAgent?: OpenAgent;
  onRequest?: (ref: PaneRef) => void;
  onLibrary: (view: LibraryView) => void;
  /** A session was moved to the trash: close the pane showing it. */
  onTrashed?: (ref: PaneRef) => void;
}) {
  const { t } = useT();
  const [query, setQuery] = useState('');
  const [worktreeCwd, setWorktreeCwd] = useState<string | null>(null);
  const [menu, setMenu] = useState<{ key: string; anchor: MenuAnchor } | null>(null);
  const setMenuFor = useCallback((key: string | null, anchor?: MenuAnchor) => setMenu(key && anchor ? { key, anchor } : null), []);
  const { meta, update, updateMany, baseline } = useSessionMeta();
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const selectionAnchor = useRef<string | null>(null);
  const [folderError, setFolderError] = useState<string | null>(null);
  const onPhone = phoneMode() || stack;
  const board = useBoard();
  const deferredQuery = useDeferredValue(query);
  const { groups, archived } = useMemo(() => groupByProject(sessions, meta, deferredQuery), [sessions, meta, deferredQuery]);
  const [closed, setClosed] = useState<Set<string>>(() => new Set());
  const [showArchived, setShowArchived] = useState(false);
  const archiveToggleRef = useRef<HTMLButtonElement>(null);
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
  // One request at a time; its outcome only shows in the dialog it was asked from.
  const [trashBusy, setTrashBusy] = useState(false);
  const trashLock = useRef(false);
  const trashingNow = useRef(trashing);
  trashingNow.current = trashing;
  const openTrash = useCallback((s: BoardSession | null) => {
    setTrashError(null);
    setTrashing(s);
  }, []);
  const confirmTrash = () => {
    if (!trashing || trashLock.current) return;
    const target = trashing;
    trashLock.current = true;
    setTrashBusy(true);
    api.trashSession(target.provider, target.id).then(
      () => {
        update(sessionKey(target), { archived: false, pinned: false, archiveRestoredAt: '', archiveTitle: '' });
        if (trashingNow.current === target) openTrash(null);
        onTrashed?.({ provider: target.provider, id: target.id });
        board.refresh();
      },
      (e: unknown) => { if (trashingNow.current === target) setTrashError(e instanceof Error ? e.message : String(e)); },
    ).finally(() => { trashLock.current = false; setTrashBusy(false); });
  };
  const boardKeys = useMemo(() => new Set(sessions.map(sessionKey)), [sessions]);
  const archivedHistoryKeys = useMemo(() => Object.keys(meta).filter(key => meta[key]?.archived && /^(claude|codex|antigravity):.+$/.test(key) && !boardKeys.has(key)), [meta, boardKeys]);
  const archivedCount = archived.length + archivedHistoryKeys.length;
  const historyHide = useMemo(() => new Set([...boardKeys, ...archivedHistoryKeys]), [boardKeys, archivedHistoryKeys]);
  const finished = useMemo(() => finishedToArchive(sessions, meta), [sessions, meta]);
  const visibleKeys = useMemo(() => groups.flatMap(g => closed.has(g.key) && deferredQuery.trim() === '' ? [] : g.sessions.map(sessionKey)), [groups, closed, deferredQuery]);
  const selectedKeys = visibleKeys.filter(key => selected.has(key));
  const selectionData = useRef({ visibleKeys, selected, selectedKeys, sessions, meta });
  selectionData.current = { visibleKeys, selected, selectedKeys, sessions, meta };
  useEffect(() => {
    // Do not archive items that are no longer visible after filtering or a poll.
    setSelected(prev => {
      const next = new Set(visibleKeys.filter(key => prev.has(key)));
      return next.size === prev.size ? prev : next;
    });
  }, [visibleKeys]);
  useEffect(() => {
    if (!open) { setMenu(null); setSelected(prev => prev.size ? new Set() : prev); }
  }, [open]);
  useEffect(() => {
    if (menu && !menu.anchor.element.isConnected) setMenu(null);
  }, [menu, groups, archived, showArchived, closed]);
  const select = useCallback((key: string, e: ReactMouseEvent) => {
    const { visibleKeys, selected } = selectionData.current;
    const toggle = e.metaKey || e.ctrlKey;
    if ((!toggle && !e.shiftKey) || !visibleKeys.includes(key)) {
      if (selected.size) setSelected(new Set());
      selectionAnchor.current = key;
      return false;
    }
    setSelected(selectSession(visibleKeys, selected, selectionAnchor.current, key, e.shiftKey, toggle));
    if (!e.shiftKey || !selectionAnchor.current || !visibleKeys.includes(selectionAnchor.current)) selectionAnchor.current = key;
    return true;
  }, []);
  // Moving a focused row into or out of the archive remounts it in another
  // group. Keep keyboard focus on that row (if visible) or on the archive toggle.
  const focusAfterMove = useCallback((key?: string) => requestAnimationFrame(() => {
    if (document.activeElement !== document.body) return;
    const target = key && Array.from(document.querySelectorAll<HTMLButtonElement>('.sidebar [data-session-key]'))
      .find(el => el.dataset.sessionKey === key);
    (target || archiveToggleRef.current)?.focus({ preventScroll: true });
  }), []);
  const updateRow = useCallback((key: string, change: SessionMeta) => {
    update(key, change);
    if (change.archived !== undefined) focusAfterMove(key);
  }, [update, focusAfterMove]);
  const archiveSelected = useCallback(() => {
    const { selectedKeys, sessions, meta } = selectionData.current;
    const keys = new Set(selectedKeys);
    updateMany(archiveMany(sessions.filter(s => keys.has(sessionKey(s)) && !meta[sessionKey(s)]?.archived)));
    setSelected(new Set());
    focusAfterMove();
  }, [updateMany, focusAfterMove]);
  const archiveMenu = useSessionContextMenu(setMenuFor);
  const expression = useMemo(() => expressionFor(sessions), [sessions]);
  const markStatus = expression === 'idle' ? undefined : t(`status.${expression}`);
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
      openAgent: onAgent,
      movePin,
      openWindow: onOpenWindow,
      dragStart: (session, e) => {
        onDragStart(session, e);
        start(session, e);
      },
      rename: setRenaming,
      menu: setMenuFor,
      select,
      archiveSelected,
      folderError: setFolderError,
      update: updateRow,
      trash: openTrash,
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
    [update, updateRow, onOpen, onAgent, onOpenNew, onOpenWindow, onDragStart, start, movePin, setMenuFor, select, archiveSelected, openTrash, onPhone, stack],
  );

  const renderRow = (s: BoardSession, pinZone = false) => {
    const key = sessionKey(s);
    const m = meta[key] ?? NO_META;
    const paneNo = paneNumbers.get(key);
    const menuOpen = menu?.key === key;
    return (
      <SessionRow
        key={key}
        s={s}
        m={m}
        unseen={isUnseen(s, m, baseline)}
        current={key === focusedKey}
        paneNo={paneNumbers.size > 1 ? paneNo : undefined}
        renaming={renaming === key}
        menuAnchor={menuOpen ? menu.anchor : undefined}
        selected={selectedKeys.includes(key)}
        selectedCount={selectedKeys.includes(key) ? selectedKeys.length : 0}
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

  const foot = <SidebarFoot compact={!open} accountsOpen={accountsOpen}
    agents={onAgent && <AgentsButton sessions={sessions} onOpen={onAgent} focusedKey={focusedKey}
      waiting={sessions.filter(s => s.status === 'needs' && !meta[sessionKey(s)]?.archived)} onRequest={onRequest ?? onOpen} />} />;

  if (!open) {
    return (
      <nav className="side-rail" aria-label={t('sidebar.label')}>
        <a href="#/" className="rail-mark" title={markStatus} aria-description={markStatus} aria-label={t('nav.workspace')}>
          <Mark size={22} />
        </a>
        {toggle}
        <span className="grow" />
        {foot}
      </nav>
    );
  }

  const showPinZone = pinned.length > 0 || (dragKey !== null && !meta[dragKey]?.pinned);
  return (
    <nav className="sidebar" aria-label={t('sidebar.label')} hidden={!active} inert={!active}>
      <div className="sidebar-head">
        <a href="#/" className="brand" title={markStatus} aria-description={markStatus} aria-label={t('nav.workspace')}>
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
        {hiddenDone > 0 && <p className="muted small sidebar-empty">{t('sidebar.hiddenDone', { n: hiddenDone })}</p>}
        <PastSessions active={active} stack={stack} query={query} hide={historyHide} paneNumbers={paneNumbers} onOpen={onOpen} onOpenNew={onOpenNew} />
        <section className="group group-archived">
          <h2 className="archive-head">
            <button type="button" className="archive-toggle" ref={archiveToggleRef}
              {...archiveMenu.bindings('archive')} aria-haspopup={undefined} aria-expanded={showArchived}
              onKeyDown={e => archiveMenu.onKeyDown('archive', e)}
              onClick={() => { if (menu?.key === 'archive') setMenuFor(null); setShowArchived(v => !v); }}>
              <Archive size={13} aria-hidden="true" />
              <span className="group-title">{t('sidebar.archived')} ({archivedCount})</span>
              <ChevronRight size={12} className="group-chev" aria-hidden="true" />
            </button>
            <IconButton className="archive-menu-trigger" label={selectedKeys.length ? t('sidebar.archiveSelected', { n: selectedKeys.length }) : t('sidebar.archiveMenu')} aria-haspopup="menu"
              aria-expanded={menu?.key === 'archive'}
              onClick={e => menu?.key === 'archive' ? setMenuFor(null) : archiveMenu.open('archive', { element: e.currentTarget })}>
              <MoreHorizontal size={14} aria-hidden="true" />
            </IconButton>
            {menu?.key === 'archive' && <Menu label={t('sidebar.archiveMenu')} anchor={menu.anchor} align="right" onClose={() => setMenuFor(null)} items={[
              { key: 'selected', label: t('sidebar.archiveSelected', { n: selectedKeys.length }), disabled: !selectedKeys.length, onSelect: archiveSelected },
              { key: 'finished', label: t('sidebar.archiveFinished', { n: finished.length }), disabled: !finished.length, onSelect: () => { updateMany(archiveMany(finished)); setSelected(new Set()); } },
              ...(selectedKeys.length ? [{ key: 'clear', label: t('sidebar.clearSelection'), onSelect: () => setSelected(new Set()) }] : []),
            ]} />}
          </h2>
          {showArchived && (
            archivedCount === 0 ? <EmptyState className="muted small sidebar-empty">{t('sidebar.archiveEmpty')}</EmptyState> :
              <ul>
                {archived.map(s => renderRow(s))}
                {archivedHistoryKeys.map(key => {
                  const colon = key.indexOf(':');
                  const provider = key.slice(0, colon) as BoardProvider;
                  const id = key.slice(colon + 1);
                  if (!['claude', 'codex', 'antigravity'].includes(provider) || !id) return null;
                  const m = meta[key];
                  return <HistorySessionRow key={key} stack={stack} item={{ provider, id, title: m.archiveTitle || id, folder: null, cwd: '', updated_at: m.archiveUpdatedAt || '' }}
                    paneNo={paneNumbers.get(key)} onOpen={onOpen} onOpenNew={onOpenNew} />;
                })}
              </ul>
          )}
        </section>
      </div>
      {foot}
      {folderError && <Dialog title={t('sidebar.openFolder')} onClose={() => setFolderError(null)}><InlineError>{folderError}</InlineError></Dialog>}
      {worktreeCwd && <WorktreesDialog cwd={worktreeCwd} sessions={sessions} onOpen={onOpen} onClose={() => setWorktreeCwd(null)} />}
      {trashing && (
        <ConfirmDialog title={t('sidebar.trashTitle')} onClose={() => openTrash(null)}
          confirmLabel={t('sidebar.trashConfirm')} onConfirm={confirmTrash}
          busy={trashBusy} busyLabel={t('sidebar.trashMoving')}>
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
