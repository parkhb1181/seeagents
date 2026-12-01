import { memo, useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent, type RefObject } from 'react';
import { Archive, Folder, Gauge, MoreHorizontal, PanelLeft, Pin, Rows2, Search, Settings as Gear } from 'lucide-react';
import { useT } from '../i18n';
import { fmtPercent, maskEmails, modelName, pickWindows, quotaLevel, rankedAccounts } from '../lib/format';
import { expressionFor, folderOf, groupByProject, isUnseen, orderSubagents, providerOfModel, sessionKey } from '../lib/status';
import { useData, useSessionMeta, useSettings } from '../state/app';
import { api } from '../api';
import { phoneMode } from '../lib/phone';
import type { BoardSession, PaneRef, SessionMeta, SubagentSummary } from '../types';
import { prefetchSessionEvents } from './Transcript';
import { PastSessions } from './History';
import { SidebarNav, type LibraryView } from './LibraryNav';
import { Menu } from './Menu';
import { AgentMark, Dialog, Mark, ProviderMark, Skeleton, StatusDot, Wordmark } from './ui';

/** Subagents drawn under their session: every one still working, then the latest few finished. */
const FINISHED_SHOWN = 3;
function visibleSubagents(subs: SubagentSummary[] = []): { shown: SubagentSummary[]; more: number } {
  const ordered = orderSubagents(subs);
  const live = ordered.filter((a) => !a.finished);
  const done = ordered
    .filter((a) => a.finished)
    .sort((a, b) => (b.updated_at || '').localeCompare(a.updated_at || ''))
    .slice(0, live.length ? 0 : FINISHED_SHOWN);
  const keep = new Set([...live, ...done].map((a) => a.agent_id));
  const shown = ordered.filter((a) => keep.has(a.agent_id));
  return { shown, more: ordered.length - shown.length };
}

function MenuLabel({ text, keys }: { text: string; keys: string }) {
  return (
    <>
      <span className="menu-text">{text}</span>
      <kbd>{keys}</kbd>
    </>
  );
}

/** Bottom of the sidebar: 5-hour quota per account, then Accounts and Settings (like Claude's profile row). */
function SidebarFoot({ compact }: { compact: boolean }) {
  const { t } = useT();
  const { dashboard } = useData();
  const { settings } = useSettings();
  const data = dashboard.data;
  const accounts = data ? rankedAccounts(data.accounts, data.recommendations).slice(0, 3) : [];
  const top = data?.recommendations[0]?.account_id;
  if (compact) {
    return (
      <div className="rail-foot">
        <a href="#/accounts" className="icon-btn" aria-label={t('nav.accounts')} title={t('nav.accounts')}>
          <Gauge size={16} aria-hidden="true" />
        </a>
        <a href="#/settings" className="icon-btn" aria-label={t('nav.settings')} title={t('nav.settings')}>
          <Gear size={16} aria-hidden="true" />
        </a>
      </div>
    );
  }
  return (
    <footer className="sidebar-foot">
      {accounts.length > 0 && (
        <ul className="foot-quota" aria-label={t('top.quota5h')}>
          {accounts.map((a) => {
            const five = pickWindows(a.windows).five?.remaining_percent ?? null;
            const level = quotaLevel(five);
            return (
              <li key={a.id} className={`lv-${level}${a.id === top ? ' foot-top' : ''}`}>
                <span className="foot-name" title={maskEmails(a.email ?? a.label, settings.privacy.mask)}>{modelName(a, data?.accounts ?? [], settings.privacy.mask)}</span>
                <span className="foot-track" aria-hidden="true">
                  <span style={{ width: `${Math.max(0, Math.min(100, five ?? 0))}%` }} />
                </span>
                <b>{fmtPercent(five)}</b>
              </li>
            );
          })}
        </ul>
      )}
      <div className="foot-row">
        <a href="#/accounts" className="foot-link">
          <Gauge size={15} aria-hidden="true" />
          <span>{t('nav.accounts')}</span>
        </a>
        <a href="#/settings" className="icon-btn" aria-label={t('nav.settings')} title={t('nav.settings')}>
          <Gear size={16} aria-hidden="true" />
        </a>
      </div>
    </footer>
  );
}


/** What a sidebar row can do; one stable object for all rows, so rows skip rendering. */
interface RowActions {
  open: (ref: PaneRef) => void;
  openNew: (ref: PaneRef) => void;
  openWindow: (ref: PaneRef) => void;
  dragStart: (session: BoardSession, e: ReactMouseEvent) => void;
  rename: (key: string | null) => void;
  menu: (key: string | null) => void;
  update: (key: string, change: SessionMeta) => void;
  trash: (s: BoardSession) => void;
  /** The pointer rests on a row (null: it left): read its events ahead. */
  hover: (ref: PaneRef | null) => void;
}

const NO_META: SessionMeta = {};

const SessionRow = memo(function SessionRow({
  s,
  m,
  unseen,
  current,
  paneNo,
  renaming,
  menuOpen,
  focusNo,
  canSplit,
  splitBelow,
  actions,
}: {
  s: BoardSession;
  m: SessionMeta;
  unseen: boolean;
  current: boolean;
  /** Pane number badge (only when more than one pane is open). */
  paneNo: number | undefined;
  renaming: boolean;
  menuOpen: boolean;
  /** Only read while the menu is open. */
  focusNo: number;
  canSplit: boolean;
  /** Phone: the "show below" button. */
  splitBelow: boolean;
  actions: RowActions;
}) {
  const { t } = useT();
  const onPhone = phoneMode();
  const key = sessionKey(s);
  const ref: PaneRef = { provider: s.provider, id: s.id };
  const name = m.title?.trim() || s.title || t('sidebar.untitled');
  const label = `${folderOf(s)} · ${name}`;
  const openRef = (r: PaneRef) => actions.open(r);
  if (renaming) {
    return (
      <li className="row row-renaming">
        <form
          className="rename-form"
          onSubmit={(e) => {
            e.preventDefault();
            const value = new FormData(e.currentTarget).get('name');
            actions.update(key, { title: typeof value === 'string' ? value.trim() : '' });
            actions.rename(null);
          }}
        >
          <input
            name="name"
            className="input rename-input"
            defaultValue={m.title?.trim() || s.title}
            aria-label={t('sidebar.renameLabel')}
            autoFocus
            onFocus={(e) => e.currentTarget.select()}
            onBlur={(e) => e.currentTarget.form?.requestSubmit()}
            onKeyDown={(e) => {
              if (e.key === 'Escape') {
                e.stopPropagation();
                actions.rename(null);
              }
            }}
          />
        </form>
      </li>
    );
  }
  const subs = visibleSubagents(s.subagents);
  return (
    <>
      <li className={`row${current ? ' current' : ''}${unseen ? ' unread' : ''}${s.status === 'done' && !unseen ? ' is-done' : ''}`}>
        <button
          type="button"
          className="row-main"
          data-session-key={key}
          aria-current={current ? 'true' : undefined}
          title={label}
          onMouseDown={(e) => actions.dragStart(s, e)}
          onMouseEnter={() => actions.hover(ref)}
          onMouseLeave={() => actions.hover(null)}
          onClick={() => openRef(ref)}
          onDoubleClick={() => actions.rename(key)}
          onContextMenu={(e) => {
            e.preventDefault();
            actions.menu(key);
          }}
          onKeyDown={(e) => {
            if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
              e.preventDefault();
              actions.menu(key);
            } else if (e.key === 'F2') {
              e.preventDefault();
              actions.rename(key);
            }
          }}
        >
          <span className="status-slot">
            <StatusDot status={s.status} size={8} unseen={unseen} researching={s.researching} />
          </span>
          <span className="row-text">{name}</span>
          <span className="sr-only">{t(`status.${s.status}`)}</span>
          {unseen && <span className="sr-only">{t('sidebar.unread')}</span>}
          <span className="row-prov">
            <ProviderMark
              provider={s.provider}
              size={13}
              title={[s.provider === 'claude' ? 'Claude Code' : s.provider === 'codex' ? 'Codex' : 'Antigravity', s.model, s.effort]
                .filter(Boolean)
                .join(' · ')}
            />
          </span>
          {paneNo !== undefined && (
            <span className="pane-badge" title={t('sidebar.paneBadge', { n: paneNo })}>
              {paneNo}
            </span>
          )}
        </button>
        {/* Phone: one tap puts this session below the one on screen (top/bottom split). */}
        {splitBelow && (
          <button
            type="button"
            className="icon-btn row-split"
            aria-label={t('sidebar.splitBelow', { title: label })}
            title={t('sidebar.splitBelow', { title: label })}
            onClick={() => actions.openNew(ref)}
          >
            <Rows2 size={15} aria-hidden="true" />
          </button>
        )}
        <button
          type="button"
          className="icon-btn row-more"
          aria-label={t('sidebar.rowMenu', { title: label })}
          aria-haspopup="menu"
          aria-expanded={menuOpen}
          onClick={() => actions.menu(menuOpen ? null : key)}
        >
          <MoreHorizontal size={14} aria-hidden="true" />
        </button>
        {menuOpen && (
          <Menu
            label={t('sidebar.rowMenu', { title: label })}
            align="right"
            onClose={() => actions.menu(null)}
            items={[
              { key: 'here', label: t('sidebar.openHere', { n: focusNo }), onSelect: () => openRef(ref) },
              {
                key: 'new',
                label: (
                  <>
                    <span className="menu-text">{t('sidebar.openNew')}</span>
                    <kbd>Ctrl \</kbd>
                  </>
                ),
                disabled: !canSplit,
                onSelect: () => actions.openNew(ref),
              },
              // A phone has no windows to open or bring forward.
              ...(onPhone
                ? []
                : [
                    { key: 'own', label: t('sidebar.openWindow'), onSelect: () => actions.openWindow(ref) },
                    {
                      key: 'window',
                      label: t('composer.goWindow'),
                      onSelect: () => void api.focusWindow(s.provider, s.id).catch(() => {}),
                    },
                  ]),
              {
                key: 'pin',
                separator: true,
                label: <MenuLabel text={m.pinned ? t('sidebar.unpin') : t('sidebar.pin')} keys="P" />,
                shortcut: 'p',
                onSelect: () => actions.update(key, { pinned: !m.pinned }),
              },
              {
                key: 'unread',
                label: <MenuLabel text={unseen ? t('sidebar.markRead') : t('sidebar.markUnread')} keys="U" />,
                shortcut: 'u',
                onSelect: () =>
                  actions.update(key, unseen ? { unread: false, seenAt: new Date().toISOString() } : { unread: true }),
              },
              { key: 'rename', label: <MenuLabel text={t('sidebar.rename')} keys="R" />, shortcut: 'r', onSelect: () => actions.rename(key) },
              {
                key: 'archive',
                separator: true,
                label: <MenuLabel text={m.archived ? t('sidebar.unarchive') : t('sidebar.archive')} keys="A" />,
                shortcut: 'a',
                onSelect: () => actions.update(key, { archived: !m.archived, pinned: m.archived ? m.pinned : false }),
              },
              ...(onPhone
                ? []
                : [{ key: 'trash', danger: true, label: <MenuLabel text={t('sidebar.trash')} keys="D" />, shortcut: 'd', onSelect: () => actions.trash(s) }]),
            ]}
          />
        )}
      </li>
      {subs.shown.length > 0 && (
        <li className="sub-tree-item">
          <ul className="sub-tree" aria-label={t('dock.label')}>
            {subs.shown.map((a) => (
              <li key={a.agent_id} className="sub-row" style={{ paddingLeft: `${Math.min(a.depth, 3) * 12}px` }}>
                <button
                  type="button"
                  className="sub-main"
                  title={[a.agent_type, a.description, a.now_doing].filter(Boolean).join(' · ')}
                  onClick={() => openRef(ref)}
                >
                  <span className="sub-elbow" aria-hidden="true" />
                  {a.status === 'running' && a.researching ? (
                    <StatusDot status="running" size={8} researching />
                  ) : (
                    <AgentMark size={11} status={a.status} label={`${t('sidebar.agent')} · ${t(`status.${a.status}`)}`} />
                  )}
                  <span className="sub-text">{a.description || a.agent_type || t('sidebar.agent')}</span>
                  <ProviderMark
                    provider={providerOfModel(a.model, s.provider)}
                    size={10}
                    title={[a.agent_type, a.model].filter(Boolean).join(' · ')}
                  />
                </button>
              </li>
            ))}
            {subs.more > 0 && (
              <li className="sub-row sub-more muted small">{t('sidebar.moreAgents', { n: subs.more })}</li>
            )}
          </ul>
        </li>
      )}
    </>
  );
});

export const Sidebar = memo(function Sidebar({
  open,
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
  onLibrary,
}: {
  open: boolean;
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
  onOpenNew: (ref: PaneRef) => void;
  onOpenWindow: (ref: PaneRef) => void;
  onDragStart: (session: BoardSession, e: ReactMouseEvent) => void;
  /** The library page open in the main area, if any. */
  libraryView: LibraryView | null;
  onNewSession: () => void;
  onLibrary: (view: LibraryView) => void;
}) {
  const { t } = useT();
  const [query, setQuery] = useState('');
  const [menuFor, setMenuFor] = useState<string | null>(null);
  const { meta, update, baseline } = useSessionMeta();
  const onPhone = phoneMode();
  const { board } = useData();
  const { groups, archived } = useMemo(() => groupByProject(sessions, meta, query), [sessions, meta, query]);
  const [closed, setClosed] = useState<Set<string>>(() => new Set());
  const [showArchived, setShowArchived] = useState(false);
  const [renaming, setRenaming] = useState<string | null>(null);
  const [trashing, setTrashing] = useState<BoardSession | null>(null);
  const [trashError, setTrashError] = useState<string | null>(null);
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
  const expression = expressionFor(sessions);

  const toggle = (
    <button
      type="button"
      className="icon-btn"
      aria-label={t('nav.toggleSidebar')}
      title={t('nav.toggleSidebar')}
      aria-pressed={open}
      onClick={onToggle}
    >
      <PanelLeft size={16} aria-hidden="true" />
    </button>
  );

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
      openWindow: onOpenWindow,
      dragStart: onDragStart,
      rename: setRenaming,
      menu: setMenuFor,
      update,
      trash: setTrashing,
      hover: (ref) => {
        clearTimeout(hoverTimer.current);
        if (ref) hoverTimer.current = setTimeout(() => prefetchSessionEvents(ref), 150);
      },
    }),
    [update, onOpen, onOpenNew, onOpenWindow, onDragStart],
  );

  const renderRow = (s: BoardSession) => {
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
        canSplit={menuOpen ? canSplit || paneNo !== undefined : false}
        splitBelow={onPhone && Boolean(focusedKey) && key !== focusedKey}
        actions={actions}
      />
    );
  };

  if (!open) {
    return (
      <nav className="side-rail" aria-label={t('sidebar.label')}>
        {toggle}
        <a href="#/" className="rail-mark" aria-label={t('nav.workspace')}>
          <Mark size={24} expression={expression} />
        </a>
        <span className="grow" />
        <SidebarFoot compact />
      </nav>
    );
  }

  return (
    <nav className="sidebar" aria-label={t('sidebar.label')}>
      <div className="sidebar-head">
        <a href="#/" className="brand" aria-label={t('nav.workspace')}>
          <Mark size={22} expression={expression} />
          <Wordmark />
        </a>
        <span className="grow" />
        {toggle}
      </div>
      {!onPhone && <SidebarNav active={libraryView} onNew={onNewSession} onView={onLibrary} />}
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
            if (e.key === 'Escape' && query) {
              e.stopPropagation();
              setQuery('');
            }
          }}
        />
        <kbd aria-hidden="true">Ctrl K</kbd>
      </div>

      <div className="sidebar-scroll">
        {loading && sessions.length === 0 && <Skeleton lines={6} />}
        {!loading && sessions.length === 0 && <p className="muted small sidebar-empty">{t('sidebar.empty')}</p>}
        {sessions.length > 0 && groups.length === 0 && query.trim() !== '' && (
          <p className="muted small sidebar-empty">{t('sidebar.noMatch', { q: query.trim() })}</p>
        )}
        {groups.map((g) => {
          const collapsed = closed.has(g.key) && query.trim() === '';
          const title = g.key === 'pinned' ? t('sidebar.pinned') : g.title;
          return (
            <section key={g.key} className={`group project-group${g.key === 'pinned' ? ' group-pinned' : ''}`}>
              <h2>
                <button type="button" aria-expanded={!collapsed} title={g.sessions[0]?.cwd ?? undefined} onClick={() => toggleGroup(g.key)}>
                  {g.key === 'pinned' ? <Pin size={12} aria-hidden="true" /> : <Folder size={12} aria-hidden="true" />}
                  <span className="group-title">{title}</span>
                  {(g.top === 'needs' || g.top === 'failed' || g.top === 'running') && <StatusDot status={g.top} />}
                  <span className="count">{g.sessions.length}</span>
                </button>
              </h2>
              {!collapsed && <ul>{g.sessions.map(renderRow)}</ul>}
            </section>
          );
        })}
        {archived.length > 0 && (
          <section className="group group-archived">
            <h2>
              <button type="button" aria-expanded={showArchived} onClick={() => setShowArchived((v) => !v)}>
                <Archive size={12} aria-hidden="true" />
                <span className="group-title">{t('sidebar.archived')}</span>
                <span className="count">{archived.length}</span>
              </button>
            </h2>
            {showArchived && <ul>{archived.map(renderRow)}</ul>}
          </section>
        )}
        {hiddenDone > 0 && <p className="muted small sidebar-empty">{t('sidebar.hiddenDone', { n: hiddenDone })}</p>}
        <PastSessions query={query} hide={boardKeys} paneNumbers={paneNumbers} onOpen={onOpen} onOpenNew={onOpenNew} />
      </div>
      <SidebarFoot compact={false} />
      {trashing && (
        <Dialog title={t('sidebar.trashTitle')} onClose={() => setTrashing(null)}>
          <p>{t('sidebar.trashBody', { title: meta[sessionKey(trashing)]?.title?.trim() || trashing.title || t('sidebar.untitled') })}</p>
          {trashError && (
            <p className="inline-error" role="alert">
              {t('common.failed', { msg: trashError })}
            </p>
          )}
          <div className="btn-row">
            <button type="button" className="btn btn-danger" onClick={confirmTrash}>
              {t('sidebar.trashConfirm')}
            </button>
            <button type="button" className="btn" onClick={() => setTrashing(null)}>
              {t('common.cancel')}
            </button>
          </div>
        </Dialog>
      )}
    </nav>
  );
});
