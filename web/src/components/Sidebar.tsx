import { IconButton, InlineError, EmptyState, Button } from './common';
import { memo, useCallback, useDeferredValue, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent, type RefObject } from 'react';
import { MessageCircleDashed, Archive, ChevronRight, CornerDownLeft, EyeOff, FolderPlus, Folder, Pencil, Bot, BotOff, MoreHorizontal, PanelLeft, Pin, Search } from 'lucide-react';
import { useT } from '../i18n';
import { allSessions, expressionFor, folderOf, groupByProject, isBackgroundAgentSession, isUnseen, projectKey, sessionKey } from '../lib/status';
import { useBoard, useSessionMeta, useSettings } from '../state/app';
import { maskEmails } from '../lib/format';
import { api } from '../api';
import { MOD } from './Shortcuts';
import { phoneMode } from '../lib/phone';
import type { BoardSession, BoardProvider, PaneRef, SessionMeta, Settings } from '../types';
import { HistorySessionRow, PastSessions } from './History';
import { Menu } from './Menu';
import { useSessionContextMenu, type MenuAnchor } from './useSessionContextMenu';
import { archiveMany, finishedToArchive, selectSession } from '../lib/archive';
import { SidebarNav, seedSearch, type LibraryView } from './LibraryNav';
import { WorktreesDialog } from './Worktrees';
import { Mark, Skeleton, Wordmark, ConfirmDialog, Dialog } from './ui';
import { AgentsButton, type OpenAgent } from './AgentsButton';
import { FolderHeading, type ChangeFolder } from './FolderHeading';
import { SidebarFoot } from './SidebarFoot';
import type { SplitSide } from '../lib/layout';
import { SessionRow, type RowActions } from './SessionRow';
import { sessionPrs } from './PrBadge';
import { groupPins } from '../lib/pinGroups';
import { usePinnedDrag } from './usePinnedDrag';

import { PinGroupDialog, type PinGroupAction } from './PinGroupDialog';
import { agentNames, type Conversation } from '../lib/conversations';
import { errorText } from '../lib/apiError';

const SUBS_OPEN_KEY = 'seeagents.sidebar.subsOpen';

const CLOSED_KEY = 'seeagents.sidebar.closed';
/** Folded projects remembered, the latest ones: folders that are gone drop out in time. */
const CLOSED_MAX = 200;

function readKeys(name: string): Set<string> {
  try {
    const raw = JSON.parse(localStorage.getItem(name) ?? '[]') as unknown;
    return new Set(Array.isArray(raw) ? raw.filter((k): k is string => typeof k === 'string') : []);
  } catch {
    return new Set();
  }
}

function saveKeys(name: string, keys: Set<string>) {
  try {
    localStorage.setItem(name, JSON.stringify([...keys]));
  } catch {
    /* Storage may be unavailable; the choice still holds for this page. */
  }
}

const ROW_PAGE = 40;
const NO_FOLDERS: NonNullable<Settings['sidebarFolders']> = {};
const EMPTY_SESSIONS: BoardSession[] = [];
const NO_META: SessionMeta = {};
const URGENT: BoardSession['status'][] = ['needs', 'failed', 'running'];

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
  mobileOpen = false,
  onNewSession,
  onPalette,
  onAgent,
  onRequest,
  onLibrary,
  onTrashed,
  conversations,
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
  mobileOpen?: boolean;
  onNewSession: () => void;
  onPalette: () => void;
  onAgent?: OpenAgent;
  onRequest?: (ref: PaneRef) => void;
  onLibrary: (view: LibraryView) => void;
  /** A session was moved to the trash: close the pane showing it. */
  onTrashed?: (ref: PaneRef) => void;
  /** Switched conversations, by the key of each of their sessions. */
  conversations?: Map<string, Conversation>;
}) {
  const { t } = useT();
  const [pinDialog, setPinDialog] = useState<PinGroupAction | null>(null);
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
  const { settings, patch } = useSettings();
  const folders = settings.sidebarFolders ?? NO_FOLDERS;
  const changeFolder = useCallback<ChangeFolder>((key, mode) => patch({ sidebarFolders: { [key]: mode } }), [patch]);
  const hideAgentRuns = settings.sidebarHideAgentRuns === true;
  const { groups: grouped, archived, stored } = useMemo(() => groupByProject(sessions, meta, deferredQuery, folders, settings.pinnedFolders, hideAgentRuns), [sessions, meta, deferredQuery, folders, settings.pinnedFolders, hideAgentRuns]);
  // A phone lists what waits, failed or runs first, flat and with its folder; the folders under it hold the rest.
  const urgent = useMemo(() => stack && deferredQuery.trim() === '' ? grouped.filter(g => g.key !== 'pinned').flatMap(g => g.sessions)
    .filter(s => URGENT.includes(s.status))
    .sort((a, b) => URGENT.indexOf(a.status) - URGENT.indexOf(b.status) || (b.updated_at ?? '').localeCompare(a.updated_at ?? '')) : EMPTY_SESSIONS,
  [stack, grouped, deferredQuery]);
  const groups = useMemo(() => urgent.length ? grouped.map(g => g.key === 'pinned' ? g : { ...g, sessions: g.sessions.filter(s => !urgent.includes(s)) })
    .filter(g => g.key === 'pinned' || g.sessions.length || g.runs.length || settings.pinnedFolders?.[g.key] != null) : grouped, [grouped, urgent, settings.pinnedFolders]);
  const storedKeys = useMemo(() => {
    const entries = Object.entries(folders);
    return {
      hidden: entries.filter(([, mode]) => mode === 'hidden').map(([key]) => key).sort(),
      archived: entries.filter(([, mode]) => mode === 'archived').map(([key]) => key).sort(),
    };
  }, [folders]);
  const [showHidden, setShowHidden] = useState(false);
  const [limits, setLimits] = useState<Record<string, number>>({});
  const setLimit = (key: string, n: number) => setLimits(prev => ({ ...prev, [key]: n }));
  const searching = deferredQuery.trim() !== '';
  const runLimit = (key: string) => limits[key] ?? (searching ? ROW_PAGE : 0);

  const [closed, setClosed] = useState<Set<string>>(() => readKeys(CLOSED_KEY));
  const [showArchived, setShowArchived] = useState(false);
  const archiveToggleRef = useRef<HTMLButtonElement>(null);
  const [renaming, setRenaming] = useState<string | null>(null);
  const [trashing, setTrashing] = useState<BoardSession | null>(null);
  const [checkpointsLeft, setCheckpointsLeft] = useState<BoardSession | null>(null);
  const [trashError, setTrashError] = useState<string | null>(null);
  const [subsOpen, setSubsOpen] = useState<Set<string>>(() => readKeys(SUBS_OPEN_KEY));
  const toggleGroup = (key: string) =>
    setClosed((prev) => {
      const keys = new Set(prev);
      if (keys.has(key)) keys.delete(key);
      else keys.add(key);
      const next = new Set([...keys].slice(-CLOSED_MAX));
      saveKeys(CLOSED_KEY, next);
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
      (done) => {
        if (done.checkpoints_left) setCheckpointsLeft(target);
        update(sessionKey(target), { archived: false, pinned: false, archiveRestoredAt: '', archiveTitle: '' });
        if (trashingNow.current === target) openTrash(null);
        onTrashed?.({ provider: target.provider, id: target.id });
        board.refresh();
      },
      (e: unknown) => { if (trashingNow.current === target) setTrashError(errorText(t, e)); },
    ).finally(() => { trashLock.current = false; setTrashBusy(false); });
  };
  const trashTitle = (s: BoardSession) => meta[sessionKey(s)]?.title?.trim() || s.title || t('sidebar.untitled');
  // What becomes of the part before a switch. A branch leaves it with the session it came from.
  const trashedLink = trashing && conversations?.get(sessionKey(trashing))?.links.at(-1);
  const trashedPart = trashedLink && !trashedLink.branch ? {
    name: agentNames[trashedLink.from.provider],
    key: [...conversations!.values()].some(chat => chat.links.some(l => l.branch && sessionKey(l.from) === sessionKey(trashedLink.from)))
      ? 'sidebar.trashEarlierBranch' as const : 'sidebar.trashEarlier' as const,
  } : null;
  const boardKeys = useMemo(() => new Set(sessions.map(sessionKey)), [sessions]);
  const archivedHistoryKeys = useMemo(() => Object.keys(meta).filter(key => meta[key]?.archived && /^(claude|codex|antigravity):.+$/.test(key) && !boardKeys.has(key)), [meta, boardKeys]);
  const olderByFolder = useMemo(() => {
    const byKey = new Map<string, string[]>();
    for (const key of archivedHistoryKeys) {
      const folder = meta[key].archiveFolder ?? '';
      if (folders[folder] === 'hidden') continue;
      const bucket = folders[folder] === 'archived' ? folder : '';
      const list = byKey.get(bucket);
      if (list) list.push(key); else byKey.set(bucket, [key]);
    }
    return byKey;
  }, [archivedHistoryKeys, folders, meta]);
  const olderArchived = olderByFolder.get('') ?? [];
  const archivedCount = archived.length + olderArchived.length + storedKeys.archived.length;
  const historyHide = useMemo(() => new Set([...boardKeys, ...archivedHistoryKeys]), [boardKeys, archivedHistoryKeys]);
  const finished = useMemo(() => finishedToArchive(sessions, meta).filter(s =>
    !folders[projectKey(s.cwd, folderOf(s))] && !(hideAgentRuns && isBackgroundAgentSession(s))), [sessions, meta, folders, hideAgentRuns]);
  const otherSessionsOpen = !settings.sidebarOthersCollapsed;
  const pinned = groups[0]?.key === 'pinned' ? groups[0].sessions : EMPTY_SESSIONS;
  const { namedGroups, byPinGroup, siblings } = useMemo(() => groupPins(pinned, meta, settings.pinGroups), [pinned, meta, settings.pinGroups]);
  const visibleKeys = useMemo(() => groups.flatMap(g => {
    if (g.key === 'pinned') return [...(byPinGroup.get('') ?? []), ...namedGroups.flatMap(({ id, collapsed }) =>
      searching || !collapsed ? byPinGroup.get(id) ?? [] : [])].map(sessionKey);
    if (!otherSessionsOpen || (closed.has(g.key) && !searching)) return [];
    return [...g.sessions, ...g.runs.slice(0, limits[g.key] ?? (searching ? ROW_PAGE : 0))].map(sessionKey);
  }), [groups, byPinGroup, namedGroups, closed, searching, limits, otherSessionsOpen]);
  const selectedKeys = useMemo(() => selected.size ? visibleKeys.filter(key => selected.has(key)) : [], [visibleKeys, selected]);
  const selectionData = useRef({ visibleKeys, selected, selectedKeys, sessions, meta });
  selectionData.current = { visibleKeys, selected, selectedKeys, sessions, meta };
  useEffect(() => {
    // Do not archive items that are no longer visible after filtering or a poll.
    setSelected(prev => {
      if (!prev.size) return prev;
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

  const { dragKey, drop, start, movePin } = usePinnedDrag(pinned, sessions, meta, update);

  // Pointer resting on a row: its events are read ahead, so opening it paints at once.
  const hoverTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(hoverTimer.current), []);
  const actions = useMemo<RowActions>(
    () => ({
      open: (ref) => {
        if (onPhone) update(`${ref.provider}:${ref.id}`, { unread: false, seenAt: new Date().toISOString() });
        onOpen(ref);
      },
      openNew: onOpenNew,
      openAgent: onAgent,
      organizePin: key => setPinDialog({ kind: 'move', key }),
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
          saveKeys(SUBS_OPEN_KEY, next);
          return next;
        }),
    }),
    [update, updateRow, onOpen, onAgent, onOpenNew, onOpenWindow, onDragStart, start, movePin, setMenuFor, select, archiveSelected, openTrash, onPhone, stack],
  );

  const everySession = useMemo(() => new Map(conversations?.size ? allSessions(board.data).map(s => [sessionKey(s), s]) : []), [board.data, conversations]);
  /** With those opened before the conversation was handed to another agent. */
  const conversationPrs = (s: BoardSession) => {
    const earlier = conversations?.get(sessionKey(s))?.links.map(link => sessionKey(link.from)) ?? [];
    const own = sessionPrs(s, meta[sessionKey(s)]);
    if (!earlier.length) return own.join('\n');
    const before = earlier.flatMap(key => sessionPrs(everySession.get(key) ?? {}, meta[key]));
    return [...new Set([...before, ...own])].join('\n');
  };

  const renderRow = (s: BoardSession, pinZone = false, place?: string) => {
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
        selected={selected.has(key)}
        selectedCount={selected.has(key) ? selectedKeys.length : 0}
        focusNo={menuOpen ? focusNo : 0}
        canSplit={!stack && menuOpen ? canSplit || paneNo !== undefined : false}
        stack={stack}
        splitBelow={!stack && onPhone && Boolean(focusedKey) && key !== focusedKey}
        pinZone={pinZone}
        place={place}
        directionalSplit={!stack && menuOpen && !onPhone && Boolean(focusedKey) && key !== focusedKey}
        canMoveUp={pinZone && menuOpen && siblings.get(key)?.[0] !== s}
        canMoveDown={pinZone && menuOpen && siblings.get(key)?.at(-1) !== s}
        dropBefore={pinZone && drop?.kind === 'pin' && drop.before === key && dragKey !== key}
        dragging={dragKey === key}
        hideSubagents={hideAgentRuns}
        subsOpen={subsOpen.has(key)}
        prs={conversationPrs(s)}
        actions={actions}
      />
    );
  };

  const renderOlder = (key: string) => {
    const colon = key.indexOf(':');
    const provider = key.slice(0, colon) as BoardProvider;
    const id = key.slice(colon + 1);
    const m = meta[key];
    return <HistorySessionRow key={key} stack={stack} item={{ provider, id, title: m.archiveTitle || id, folder: null, cwd: '', updated_at: m.archiveUpdatedAt || '' }}
      paneNo={paneNumbers.get(key)} onOpen={onOpen} onOpenNew={onOpenNew} />;
  };

  const foot = <SidebarFoot compact={!open}
    action={(onPhone || stack) && <Button type="button" variant="primary" disabled={!canCreate} onClick={onNewSession}>{t('library.newSession')}</Button>} accountsOpen={accountsOpen}
    agents={onAgent && <AgentsButton sessions={sessions} onOpen={onAgent} focusedKey={focusedKey}
      waiting={sessions.filter(s => s.status === 'needs' && !meta[sessionKey(s)]?.archived)} onRequest={onRequest ?? onOpen} />} />;

  const temporary = !phoneMode() && (settings.providers.codex || settings.providers.claude) && (
    <a className="icon-btn" href="#/temporary" target="_blank" rel="noopener"
      aria-label={t('temporary.title')} title={t('temporary.title')}><MessageCircleDashed size={17} /></a>
  );

  if (!open) {
    return (
      <nav className="side-rail" aria-label={t('sidebar.label')}>
        <a href="#/" className="rail-mark" title={markStatus} aria-description={markStatus} aria-label={t('nav.workspace')}>
          <Mark size={22} />
        </a>
        {toggle}
        {temporary}
        <span className="grow" />
        {foot}
      </nav>
    );
  }

  const showPinZone = namedGroups.length > 0 || pinned.length > 0 || (dragKey !== null && !meta[dragKey]?.pinned);
  return (
    <nav className="sidebar" aria-label={t('sidebar.label')} hidden={!active} inert={!active}>
      <div className="sidebar-head">
        <a href="#/" className="brand" title={markStatus} aria-description={markStatus} aria-label={t('nav.workspace')}>
          <Wordmark />
        </a>
        <span className="grow" />
        {temporary}
        {!stack && toggle}
      </div>
      {!onPhone && !stack && <SidebarNav active={libraryView} phone={settings.labs?.phone === true} mobileOpen={mobileOpen} onNew={onNewSession} onView={onLibrary} onPalette={onPalette} />}
      <div className="search">
        <Search size={14} aria-hidden="true" />
        <input
          ref={searchRef}
          type="search"
          value={query}
          placeholder={t('sidebar.search')}
          aria-label={t('sidebar.search')}
          aria-keyshortcuts={MOD === '⌘' ? 'Meta+K' : 'Control+K'}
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
        {!stack && <kbd aria-hidden="true">{MOD} K</kbd>}
      </div>
      {!onPhone && !stack && trimmed.length >= 2 && (
        <button type="button" className="search-all" onClick={searchConversations}>
          <Search size={13} aria-hidden="true" />
          <span className="search-all-text">{t('sidebar.searchAll', { q: trimmed })}</span>
          <CornerDownLeft size={12} aria-hidden="true" />
        </button>
      )}

      <div className={`sidebar-scroll${dragKey ? ' is-dragging' : ''}`}>
        {urgent.length > 0 && <section className="group phone-now" aria-label={t('sidebar.now')}>
          <ul>{urgent.map(s => renderRow(s, false, folderOf(s)))}</ul>
        </section>}
        <section className={`group group-pinned${showPinZone ? '' : ' pin-empty'}${drop?.kind === 'pin' ? ' drop-on' : ''}`} data-drop="pin">
          <h2 className="session-list-head">
            <span className="group-head">
              {showPinZone && <Pin size={12} aria-hidden="true" />}
              <span className="group-title">{t(showPinZone ? 'sidebar.pinned' : 'sidebar.label')}</span>
            </span>
            <IconButton label={t('pinGroups.create')} onClick={() => setPinDialog({ kind: 'create' })}><FolderPlus size={15} /></IconButton>
            <IconButton className="agent-run-filter" label={t('sidebar.hideAgentRuns')}
              title={t(hideAgentRuns ? 'sidebar.showAgentRuns' : 'sidebar.hideAgentRuns')}
              aria-pressed={hideAgentRuns} onClick={() => patch({ sidebarHideAgentRuns: !hideAgentRuns })}>
              {hideAgentRuns ? <BotOff size={16} aria-hidden="true" /> : <Bot size={16} aria-hidden="true" />}
            </IconButton>
          </h2>
          {byPinGroup.has('') && <ul>{byPinGroup.get('')!.map(s => renderRow(s, true))}</ul>}
          {namedGroups.map(({ id, name, collapsed }) => {
            const rows = byPinGroup.get(id) ?? [];
            if (searching && !rows.length) return null;
            const expanded = searching || !collapsed;
            return <div key={id} data-pin-group={id} className={'pin-collection' + (drop?.kind === 'pin' && drop.group === id ? ' pin-over' : '')}>
              <div className="pin-collection-head">
                <button type="button" className="pin-collection-toggle" aria-expanded={expanded} onClick={() => patch({ pinGroups: { [id]: { collapsed: !collapsed } } })}>
                  <ChevronRight size={12} /><Folder size={13} /><span>{name}</span><small>{rows.length}</small>
                </button>
                <IconButton label={t('pinGroups.editNamed', { name })} onClick={() => setPinDialog({ kind: 'edit', id })}><Pencil size={12} /></IconButton>
              </div>
              {expanded && rows.length > 0 && <ul>{rows.map(s => renderRow(s, true))}</ul>}
            </div>;
          })}
          {!pinned.length && !namedGroups.length && showPinZone && <p className="pin-drop-hint">{t('sidebar.pinDrop')}</p>}
        </section>
        {(showPinZone || !otherSessionsOpen) && <button className="other-sessions-toggle" type="button" aria-expanded={otherSessionsOpen} data-drop="unpin"
          onClick={() => patch({ sidebarOthersCollapsed: otherSessionsOpen })}>
          <ChevronRight size={14} aria-hidden="true" />{t('sidebar.otherSessions')}
        </button>}
        {otherSessionsOpen && <>
        {loading && sessions.length === 0 && <Skeleton lines={6} />}
        {!loading && sessions.length === 0 && !groups.length && <EmptyState className="muted small sidebar-empty">{t('sidebar.empty')}</EmptyState>}
        {!loading && hideAgentRuns && !groups.length && !trimmed && sessions.some(isBackgroundAgentSession) &&
          <EmptyState className="muted small sidebar-empty">{t('sidebar.agentRunsHidden')}</EmptyState>}
        {sessions.length > 0 && groups.length === 0 && !urgent.length && trimmed !== '' && (
          <EmptyState className="muted small sidebar-empty">{t('sidebar.noMatch', { q: trimmed })}</EmptyState>
        )}
        <div className={`group-list${drop?.kind === 'unpin' ? ' drop-on' : ''}`} data-drop="unpin">
          {groups.map((g) => {
            if (g.key === 'pinned') return null;
            const collapsed = closed.has(g.key) && trimmed === '';
            return (
              <section key={g.key} className="group project-group">
                <FolderHeading folderKey={g.key} title={g.title} top={g.top} count={g.sessions.length + g.runs.length}
                  open={!collapsed} onToggle={() => toggleGroup(g.key)} onChange={changeFolder} onWorktrees={setWorktreeCwd} />
                {!collapsed && <>
                  <ul>{g.sessions.map(s => renderRow(s))}</ul>
                  {settings.pinnedFolders?.[g.key] != null && !g.sessions.length && !g.runs.length && !searching && <PastSessions folder={g.key} active={active} stack={stack}
                    query="" hide={historyHide} paneNumbers={paneNumbers} onOpen={onOpen} onOpenNew={onOpenNew} />}
                  {g.runs.length > 0 && <div className="sidebar-runs">
                    <button type="button" aria-expanded={runLimit(g.key) > 0} onClick={() => setLimit(g.key, runLimit(g.key) ? 0 : ROW_PAGE)}>
                      <Bot size={13} /><span>{t('sidebar.agentRuns')}</span><span className="count">{g.runs.length}</span>
                      <ChevronRight size={12} className="group-chev" />
                    </button>
                    {runLimit(g.key) > 0 && <>
                      <ul>{g.runs.slice(0, runLimit(g.key)).map(s => renderRow(s))}</ul>
                      {g.runs.length > runLimit(g.key) && <button type="button" onClick={() => setLimit(g.key, runLimit(g.key) + ROW_PAGE)}>{t('sidebar.moreRows')}</button>}
                    </>}
                  </div>}
                </>}
              </section>
            );
          })}
        </div>
        {hiddenDone > 0 && <p className="muted small sidebar-empty">{t('sidebar.hiddenDone', { n: hiddenDone })}</p>}
        {storedKeys.hidden.length > 0 && <section className="group">
          <h2><button type="button" aria-expanded={showHidden} onClick={() => setShowHidden(v => !v)}>
            <EyeOff size={13} /><span className="group-title">{t('sidebar.hiddenFolders')}</span><span className="count">{storedKeys.hidden.length}</span>
            <ChevronRight size={12} className="group-chev" />
          </button></h2>
          {showHidden && storedKeys.hidden.map(key => <div className="saved-folder" key={key}>
            <span>{maskEmails(key.slice(key.indexOf(':') + 1), settings.privacy.mask || settings.privacy.redactSecrets)}</span>
            <Button small onClick={() => changeFolder(key, null)}>{t('sidebar.restoreFolder')}</Button>
          </div>)}
        </section>}
        <PastSessions folderModes={folders} onFolderChange={changeFolder} active={active} stack={stack} query={query} hide={historyHide} paneNumbers={paneNumbers} onOpen={onOpen} onOpenNew={onOpenNew} />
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
              <>
                {storedKeys.archived.map(key => {
                  const rows = stored.get(key) ?? [];
                  const older = olderByFolder.get(key) ?? [];
                  const total = rows.length + older.length;
                  const limit = limits['archive:' + key] ?? 0;
                  const path = key.slice(key.indexOf(':') + 1);
                  return <section className="project-group" key={key}>
                    <FolderHeading folderKey={key} title={path} count={total} open={limit > 0} mode="archived"
                      onToggle={() => setLimit('archive:' + key, limit ? 0 : ROW_PAGE)} onChange={changeFolder} />
                    {limit > 0 && <>
                      <ul>{rows.slice(0, limit).map(s => renderRow(s))}{older.slice(0, Math.max(0, limit - rows.length)).map(renderOlder)}</ul>
                      {total > limit && <Button small onClick={() => setLimit('archive:' + key, limit + ROW_PAGE)}>{t('sidebar.moreRows')}</Button>}
                      <PastSessions folder={key} active={active} stack={stack} query={query} hide={historyHide} paneNumbers={paneNumbers} onOpen={onOpen} onOpenNew={onOpenNew} />
                    </>}
                  </section>;
                })}
                <ul>
                {archived.map(s => renderRow(s))}
                {olderArchived.map(renderOlder)}
              </ul></>
          )}
        </section>
        </>}
      </div>
      {foot}
      {pinDialog && <PinGroupDialog action={pinDialog} onClose={() => setPinDialog(null)} />}
      {folderError && <Dialog title={t(folderError === t('composer.focusFail') ? 'composer.goWindow' : 'ev.error')} onClose={() => setFolderError(null)}><InlineError>{folderError}</InlineError></Dialog>}
      {worktreeCwd && <WorktreesDialog cwd={worktreeCwd} sessions={sessions} onOpen={onOpen} onClose={() => setWorktreeCwd(null)} />}
      {checkpointsLeft && <Dialog title={t('sidebar.checkpointsLeftTitle')} onClose={() => setCheckpointsLeft(null)}>
        <p>{t('sidebar.checkpointsLeft', { title: trashTitle(checkpointsLeft), ref: `refs/seeagents/checkpoints/${checkpointsLeft.provider}/${checkpointsLeft.id}` })}</p>
      </Dialog>}
      {trashing && (
        <ConfirmDialog title={t('sidebar.trashTitle')} onClose={() => openTrash(null)}
          confirmLabel={t('sidebar.trashConfirm')} onConfirm={confirmTrash}
          busy={trashBusy} busyLabel={t('sidebar.trashMoving')}>
          <p>{t(trashing.provider === 'antigravity' ? 'sidebar.trashAntigravityBody' : trashing.provider === 'claude' ? 'sidebar.trashClaudeBody' : 'sidebar.trashBody', { title: trashTitle(trashing) })}</p>
          {trashedPart && <p>{t(trashedPart.key, { name: trashedPart.name })}</p>}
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
