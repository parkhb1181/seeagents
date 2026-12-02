import { memo, useCallback, useDeferredValue, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent, type RefObject } from 'react';
import { BarChart3, ChevronRight, CornerDownLeft, Eye, EyeOff, Folder, GitBranch, Gauge, MoreHorizontal, PanelLeft, Pin, Rows2, Search, Settings as Gear, Zap } from 'lucide-react';
import { useT } from '../i18n';
import { dateFormat, fmtDuration, fmtPercent, fmtTime, maskEmails, quotaLevel, rankedAccounts, headlineWindow, secondsUntil, type Lang } from '../lib/format';
import { displayTitle, sameTitle } from '../lib/title';
import { expressionFor, folderOf, groupByProject, isUnseen, orderSubagents, providerOfModel, sessionKey } from '../lib/status';
import { useBoard, useDashboard, useSessionMeta, useSettings } from '../state/app';
import { api } from '../api';
import { phoneMode } from '../lib/phone';
import type { BoardSession, PaneRef, PublicAccount, SessionMeta, SubagentSummary } from '../types';
import { prefetchSessionEvents } from './Transcript';
import { PastSessions } from './History';
import { SidebarNav, seedSearch, type LibraryView } from './LibraryNav';
import { SubagentTally } from './SubagentTally';
import type { SplitSide } from '../lib/layout';
import { Menu } from './Menu';
import { WorktreesDialog } from './Worktrees';
import { AgentMark, Dialog, Mark, ProviderMark, Skeleton, StatusDot, Wordmark } from './ui';

/** Subagents listed under their session, minus the ones that only repeat its title
 *  (Antigravity echoes the session's own request as an agent). */
function listedSubagents(subs: SubagentSummary[] = [], ...titles: string[]): SubagentSummary[] {
  return orderSubagents(subs).filter((a) => !titles.some((title) => sameTitle(a.description || a.agent_type, title)));
}

const SUBS_OPEN_KEY = 'seeagents.sidebar.subsOpen';

function readSubsOpen(): Set<string> {
  try {
    const raw = JSON.parse(localStorage.getItem(SUBS_OPEN_KEY) ?? '[]') as unknown;
    return new Set(Array.isArray(raw) ? raw.filter((k): k is string => typeof k === 'string') : []);
  } catch {
    return new Set();
  }
}

function MenuLabel({ text, keys }: { text: string; keys: string }) {
  return (
    <>
      <span className="menu-text">{text}</span>
      <kbd>{keys}</kbd>
    </>
  );
}

/** Short reset time for the sidebar: the clock time within 20 hours, else a numeric date. */
function footReset(iso: string | null | undefined, lang: Lang, clock: '24h' | '12h'): string {
  const left = secondsUntil(iso);
  if (left === null) return '';
  if (left <= 20 * 3600) return fmtTime(iso, lang, clock);
  return dateFormat(lang, { month: 'numeric', day: 'numeric' }).format(new Date(iso as string));
}

/** Short row name: the service is the mark, so the plan (or the account's own name) is enough;
 *  the label tells two accounts with the same service and plan apart. */
function footName(a: PublicAccount, all: PublicAccount[]): string {
  const base = a.plan?.trim() || a.label?.trim() || a.provider_name;
  const twins = all.filter((x) => x.enabled && x.provider === a.provider && (x.plan?.trim() || x.label?.trim() || x.provider_name) === base);
  return twins.length > 1 && a.label?.trim() ? a.label.trim() : base;
}

/** Bottom of the sidebar: the headline limit per account, then Accounts and Settings (like Claude's profile row). */
function SidebarFoot({ compact, usageOn, onUsage }: { compact: boolean; usageOn: boolean; onUsage: () => void }) {
  const { t, lang } = useT();
  const dashboard = useDashboard();
  const { settings } = useSettings();
  const data = dashboard.data;
  const ranked = data ? rankedAccounts(data.accounts, data.recommendations) : [];
  const accounts = ranked.slice(0, 3);
  const more = ranked.length - accounts.length;
  const top = data?.recommendations[0]?.account_id;
  // The lowest headline limit colours the rail's gauge when it runs low.
  const lowest = ranked
    .map((a) => headlineWindow(a.windows).win?.remaining_percent)
    .filter((v): v is number => typeof v === 'number')
    .sort((x, y) => x - y)[0];
  const railLevel = quotaLevel(lowest);
  // The usage page lives here (not in the top menu): it belongs with the limits.
  const usage = (
    <button
      type="button"
      className={`icon-btn${usageOn ? ' on' : ''}`}
      aria-label={t('usage.title')}
      title={t('usage.title')}
      aria-pressed={usageOn}
      onClick={onUsage}
    >
      <BarChart3 size={16} aria-hidden="true" />
    </button>
  );
  if (compact) {
    return (
      <div className="rail-foot">
        <a href="#/accounts" className={`icon-btn rail-gauge lv-${railLevel}`} aria-label={t('nav.accounts')} title={t('nav.accounts')}>
          <Gauge size={16} aria-hidden="true" />
        </a>
        {!phoneMode() && usage}
        <a href="#/settings" className="icon-btn" aria-label={t('nav.settings')} title={t('nav.settings')}>
          <Gear size={16} aria-hidden="true" />
        </a>
      </div>
    );
  }
  return (
    <footer className="sidebar-foot">
      {accounts.length > 0 && (
        <ul className="foot-quota" aria-label={t('nav.accounts')}>
          {accounts.map((a) => {
            const head = headlineWindow(a.windows);
            const pct = head.win?.remaining_percent ?? null;
            const level = quotaLevel(pct);
            const name = footName(a, data?.accounts ?? []);
            const reset = footReset(head.win?.resets_at, lang, settings.clock);
            const windowName = head.weekly ? t('acct.week') : t('acct.five');
            const tip = [
              maskEmails(`${a.provider_name} · ${a.label || name}${a.email ? ` (${a.email})` : ''}`, settings.privacy.mask),
              `${windowName} ${fmtPercent(pct)}`,
              reset && t('quota.resetsAt', { when: reset }),
            ]
              .filter(Boolean)
              .join(' · ');
            return (
              <li key={a.id} className={`lv-${level}${a.id === top ? ' foot-top' : ''}`} title={tip}>
                <ProviderMark provider={a.provider} size={12} />
                <span className="foot-name" aria-hidden="true">
                  {a.id === top && <Zap size={10} aria-hidden="true" className="foot-zap" />}
                  {maskEmails(name, settings.privacy.mask)}
                </span>
                <span className="foot-weekly" aria-hidden="true" title={head.weekly ? t('quota.weeklyOnly') : undefined}>
                  {head.weekly ? t('quota.weekShort') : ''}
                </span>
                <span className="foot-track" aria-hidden="true">
                  <span style={{ transform: `scaleX(${Math.max(0, Math.min(100, pct ?? 0)) / 100})` }} />
                </span>
                <b aria-hidden="true">{fmtPercent(pct)}</b>
                <span className="foot-reset" aria-hidden="true">
                  {reset}
                </span>
                <span className="sr-only">{tip}</span>
              </li>
            );
          })}
        </ul>
      )}
      <div className="foot-row">
        <a href="#/accounts" className="foot-link">
          <Gauge size={15} aria-hidden="true" />
          <span>{t('nav.accounts')}</span>
          {more > 0 && <span className="foot-more">+{more}</span>}
        </a>
        {!phoneMode() && usage}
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
  openNew: (ref: PaneRef, side?: SplitSide) => void;
  movePin: (key: string, offset: -1 | 1) => void;
  openWindow: (ref: PaneRef) => void;
  dragStart: (session: BoardSession, e: ReactMouseEvent) => void;
  rename: (key: string | null) => void;
  menu: (key: string | null) => void;
  update: (key: string, change: SessionMeta) => void;
  trash: (s: BoardSession) => void;
  /** The pointer rests on a row (null: it left): read its events ahead. */
  hover: (ref: PaneRef | null) => void;
  /** Open or close the subagent list under a session. */
  toggleSubs: (key: string) => void;
}

const NO_META: SessionMeta = {};

/** One subagent in the opened list: what it is, what it does now, how long it has run. */
function SubagentLine({ a, parent, onOpen }: { a: SubagentSummary; parent: BoardSession; onOpen: () => void }) {
  const { t, lang } = useT();
  const what = a.description || a.agent_type || t('sidebar.agent');
  const now = a.status === 'running' || a.status === 'needs' ? a.now_doing : '';
  return (
    <li className={`sb-sub st-${a.status}`} style={{ paddingLeft: `${Math.min(Math.max(a.depth - 1, 0), 3) * 12}px` }}>
      <button
        type="button"
        className="sb-sub-main"
        title={[a.agent_type, a.description, a.now_doing, a.model].filter(Boolean).join(' · ')}
        onClick={onOpen}
      >
        <span className="sb-sub-dot">
          {a.status === 'running' && a.researching ? (
            <StatusDot status="running" size={7} researching />
          ) : (
            <AgentMark size={11} status={a.status} label={`${t('sidebar.agent')} · ${t(`status.${a.status}`)}`} />
          )}
        </span>
        <span className="sb-sub-body">
          <span className="sb-sub-text">{displayTitle(what)}</span>
          <span className="sb-sub-meta">
            {a.agent_type && a.description ? <span className="sb-sub-type">{a.agent_type}</span> : null}
            {a.status !== 'running' && <span className={`sb-sub-state st-${a.status}`}>{t(`status.${a.status}`)}</span>}
            {now && <span className="sb-sub-now">{now}</span>}
            <span className="sb-sub-time">{fmtDuration(a.elapsed_seconds, lang)}</span>
          </span>
        </span>
        <ProviderMark provider={providerOfModel(a.model, parent.provider)} size={10} title={[a.agent_type, a.model].filter(Boolean).join(' · ')} />
      </button>
    </li>
  );
}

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
  pinZone,
  canMoveUp,
  canMoveDown,
  directionalSplit,
  dropBefore,
  dragging,
  subsOpen,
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
  /** Drawn in the pinned section: a drop here puts the dragged session before this one. */
  pinZone: boolean;
  canMoveUp: boolean;
  canMoveDown: boolean;
  directionalSplit: boolean;
  /** A dragged session would land just above this row. */
  dropBefore: boolean;
  /** This row is being dragged. */
  dragging: boolean;
  subsOpen: boolean;
  actions: RowActions;
}) {
  const { t } = useT();
  const onPhone = phoneMode();
  const key = sessionKey(s);
  const ref: PaneRef = { provider: s.provider, id: s.id };
  const { settings: { privacy } } = useSettings();
  const hideEmails = privacy.mask || privacy.redactSecrets;
  const custom = m.title?.trim();
  const fullName = custom || s.title || t('sidebar.untitled');
  // A name the user gave is shown as typed; a first request is tidied for the list.
  const name = maskEmails(custom || (s.title ? displayTitle(s.title) : t('sidebar.untitled')), hideEmails);
  const label = maskEmails(`${folderOf(s)} · ${fullName}`, hideEmails);
  const hidden = Boolean(m.archived);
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
  const subs = hidden ? [] : listedSubagents(s.subagents, s.title, name);
  const classes = [
    'row',
    current && 'current',
    unseen && 'unread',
    s.status === 'done' && !unseen && 'is-done',
    hidden && 'is-hidden',
    dropBefore && 'drop-before',
    dragging && 'is-dragging',
  ]
    .filter(Boolean)
    .join(' ');
  return (
    <>
      <li className={classes} data-drop-before={pinZone ? key : undefined}>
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
            <StatusDot status={s.status} size={7} unseen={unseen} researching={s.researching} />
          </span>
          <span className="row-text">{name}</span>
          <span className="sr-only">{t(`status.${s.status}`)}</span>
          {unseen && <span className="sr-only">{t('sidebar.unread')}</span>}
          <span className="row-end">
            {paneNo !== undefined && (
              <span className="pane-badge" title={t('sidebar.paneBadge', { n: paneNo })}>
                {paneNo}
              </span>
            )}
            <span className="row-prov">
              <ProviderMark
                provider={s.provider}
                size={12}
                title={[s.provider === 'claude' ? 'Claude Code' : s.provider === 'codex' ? 'Codex' : 'Antigravity', s.model, s.effort]
                  .filter(Boolean)
                  .join(' · ')}
              />
            </span>
          </span>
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
        <span className="row-acts">
          {!onPhone && (
            <button
              type="button"
              className="icon-btn row-hide"
              aria-label={`${hidden ? t('sidebar.unarchive') : t('sidebar.archive')} · ${label}`}
              title={hidden ? t('sidebar.unarchive') : t('sidebar.archive')}
              onClick={() => actions.update(key, { archived: !hidden, pinned: hidden ? m.pinned : false })}
            >
              {hidden ? <Eye size={14} aria-hidden="true" /> : <EyeOff size={14} aria-hidden="true" />}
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
        </span>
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
                    <span className="menu-text">{t(directionalSplit ? 'a11y.right' : 'sidebar.openNew')}</span>
                    <kbd>Ctrl \</kbd>
                  </>
                ),
                disabled: !canSplit,
                onSelect: () => actions.openNew(ref),
              },
              ...(directionalSplit ? (['left', 'top', 'bottom'] as const).map(side => ({
                key: side, label: t(`a11y.${side}`), disabled: !canSplit, onSelect: () => actions.openNew(ref, side),
              })) : []),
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
                onSelect: () => actions.update(key, m.pinned ? { pinned: false } : { pinned: true, archived: false, pinOrder: Date.now() }),
              },
              ...(pinZone ? [
                { key: 'move-up', label: t('a11y.movePinUp'), disabled: !canMoveUp, onSelect: () => actions.movePin(key, -1) },
                { key: 'move-down', label: t('a11y.movePinDown'), disabled: !canMoveDown, onSelect: () => actions.movePin(key, 1) },
              ] : []),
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
                label: <MenuLabel text={hidden ? t('sidebar.unarchive') : t('sidebar.archive')} keys="H" />,
                shortcut: 'h',
                onSelect: () => actions.update(key, { archived: !hidden, pinned: hidden ? m.pinned : false }),
              },
              ...(onPhone
                ? []
                : [{ key: 'trash', danger: true, label: <MenuLabel text={t('sidebar.trash')} keys="D" />, shortcut: 'd', onSelect: () => actions.trash(s) }]),
            ]}
          />
        )}
      </li>
      {subs.length > 0 && (
        <li className={`sb-subs${subsOpen ? ' open' : ''}`}>
          <button
            type="button"
            className="sb-sub-sum"
            aria-expanded={subsOpen}
            aria-label={`${t('sidebar.subToggle', { title: name })}`}
            onClick={() => actions.toggleSubs(key)}
          >
            <ChevronRight size={12} className="sb-sub-chev" aria-hidden="true" />
            <SubagentTally subs={subs} />
          </button>
          {subsOpen && (
            <ul className="sb-sub-list" aria-label={t('dock.label')}>
              {subs.map((a) => (
                <SubagentLine key={a.agent_id} a={a} parent={s} onOpen={() => openRef(ref)} />
              ))}
            </ul>
          )}
        </li>
      )}
    </>
  );
});

export const Sidebar = memo(function Sidebar({
  open, narrow,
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
  const onPhone = phoneMode();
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
    if (covered || open !== lastOpen.current) toggleRef.current?.focus({ preventScroll: true });
    lastOpen.current = open;
  }, [open, narrow]);

  const toggle = (
    <button
      type="button"
      className="icon-btn"
      aria-label={t('nav.toggleSidebar')}
      title={t('nav.toggleSidebar')}
      aria-expanded={open}
      ref={toggleRef}
      onClick={onToggle}
    >
      <PanelLeft size={16} aria-hidden="true" />
    </button>
  );

  // ── pinning by drag: a row dropped on the pinned section is pinned (or moved
  // within it); a pinned row dropped on the list below is unpinned. This rides on
  // the same mouse drag that drops sessions onto panes, which ignores the sidebar.
  const pinned = groups[0]?.key === 'pinned' ? groups[0].sessions : [];
  const pinnedRef = useRef(pinned);
  pinnedRef.current = pinned;
  const rowData = useRef({ sessions, meta });
  rowData.current = { sessions, meta };
  const placePin = useCallback((key: string, before: string | null) => {
    if (key === before) return;
    const { sessions, meta } = rowData.current;
    const all = groupByProject(sessions, meta).groups.find(group => group.key === 'pinned');
    const order = (all?.sessions ?? []).map(sessionKey).filter(k => k !== key);
    const at = before ? order.indexOf(before) : -1;
    order.splice(at < 0 ? order.length : at, 0, key);
    order.forEach((k, i) => {
      if (k === key) update(k, { pinned: true, archived: false, pinOrder: i });
      else if (meta[k]?.pinOrder !== i) update(k, { pinOrder: i });
    });
  }, [update]);
  const press = useRef<{ key: string; x: number; y: number } | null>(null);
  const dragKeyRef = useRef<string | null>(null);
  const [dragKey, setDragKey] = useState<string | null>(null);
  const [drop, setDrop] = useState<{ kind: 'pin'; before: string | null } | { kind: 'unpin' } | null>(null);
  const dropRef = useRef(drop);
  dropRef.current = drop;
  useEffect(() => {
    const targetAt = (x: number, y: number) => {
      const el = document.elementFromPoint(x, y);
      const before = el?.closest<HTMLElement>('[data-drop-before]');
      if (before) return { kind: 'pin' as const, before: before.dataset.dropBefore ?? null };
      const zone = el?.closest<HTMLElement>('[data-drop]');
      if (zone?.dataset.drop === 'pin') return { kind: 'pin' as const, before: null };
      if (zone?.dataset.drop === 'unpin') return { kind: 'unpin' as const };
      return null;
    };
    const onMove = (e: MouseEvent) => {
      const p = press.current;
      if (!p) return;
      if (!dragKeyRef.current) {
        if (Math.hypot(e.clientX - p.x, e.clientY - p.y) <= 5) return;
        dragKeyRef.current = p.key;
        setDragKey(p.key);
      }
      const target = targetAt(e.clientX, e.clientY);
      const isPinned = Boolean(rowData.current.meta[p.key]?.pinned);
      // Dropping an unpinned row on the list it is already in does nothing.
      setDrop(target?.kind === 'unpin' && !isPinned ? null : target);
    };
    const onUp = () => {
      const key = dragKeyRef.current;
      const target = dropRef.current;
      press.current = null;
      dragKeyRef.current = null;
      setDragKey(null);
      setDrop(null);
      if (!key || !target) return;
      if (target.kind === 'unpin') {
        update(key, { pinned: false });
        return;
      }
      placePin(key, target.before);
    };
    window.addEventListener('mousemove', onMove);
    window.addEventListener('mouseup', onUp);
    return () => {
      window.removeEventListener('mousemove', onMove);
      window.removeEventListener('mouseup', onUp);
    };
  }, [update, placePin]);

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
      movePin: (key, step) => {
        const order = pinnedRef.current.map(sessionKey);
        const at = order.indexOf(key);
        if (at >= 0 && order[at + step]) placePin(key, order[at + (step < 0 ? -1 : 2)] ?? null);
      },
      openWindow: onOpenWindow,
      dragStart: (session, e) => {
        onDragStart(session, e);
        if (e.button === 0) press.current = { key: sessionKey(session), x: e.clientX, y: e.clientY };
      },
      rename: setRenaming,
      menu: setMenuFor,
      update,
      trash: setTrashing,
      hover: (ref) => {
        clearTimeout(hoverTimer.current);
        if (ref) hoverTimer.current = setTimeout(() => prefetchSessionEvents(ref), 150);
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
    [update, placePin, onOpen, onOpenNew, onOpenWindow, onDragStart],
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
        canSplit={menuOpen ? canSplit || paneNo !== undefined : false}
        splitBelow={onPhone && Boolean(focusedKey) && key !== focusedKey}
        pinZone={pinZone}
        directionalSplit={menuOpen && !onPhone && Boolean(focusedKey) && key !== focusedKey}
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
    <nav className="sidebar" aria-label={t('sidebar.label')}>
      <div className="sidebar-head">
        <a href="#/" className="brand" aria-label={t('nav.workspace')}>
          <Mark size={22} expression={expression} />
          <Wordmark />
        </a>
        <span className="grow" />
        {toggle}
      </div>
      {onPhone && <button type="button" className="btn btn-small" onClick={onNewSession}>{t('library.newSession')}</button>}
      {!onPhone && <SidebarNav active={libraryView} onNew={onNewSession} onView={onLibrary} onPalette={onPalette} />}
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
            } else if (e.key === 'Enter' && !onPhone) {
              e.preventDefault();
              searchConversations();
            }
          }}
        />
        <kbd aria-hidden="true">Ctrl K</kbd>
      </div>
      {!onPhone && trimmed.length >= 2 && (
        <button type="button" className="search-all" onClick={searchConversations}>
          <Search size={13} aria-hidden="true" />
          <span className="search-all-text">{t('sidebar.searchAll', { q: trimmed })}</span>
          <CornerDownLeft size={12} aria-hidden="true" />
        </button>
      )}

      <div className={`sidebar-scroll${dragKey ? ' is-dragging' : ''}`}>
        {loading && sessions.length === 0 && <Skeleton lines={6} />}
        {!loading && sessions.length === 0 && <p className="muted small sidebar-empty">{t('sidebar.empty')}</p>}
        {sessions.length > 0 && groups.length === 0 && trimmed !== '' && (
          <p className="muted small sidebar-empty">{t('sidebar.noMatch', { q: trimmed })}</p>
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
        <PastSessions query={query} hide={historyHide} paneNumbers={paneNumbers} onOpen={onOpen} onOpenNew={onOpenNew} />
      </div>
      {foot}
      {worktreeCwd && <WorktreesDialog cwd={worktreeCwd} sessions={sessions} onOpen={onOpen} onClose={() => setWorktreeCwd(null)} />}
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
            <button type="button" className="btn" data-dialog-initial onClick={() => setTrashing(null)}>
              {t('common.cancel')}
            </button>
          </div>
        </Dialog>
      )}
    </nav>
  );
});
