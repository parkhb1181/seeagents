import { useMemo, useState, type MouseEvent as ReactMouseEvent, type RefObject } from 'react';
import { Gauge, GripVertical, MoreHorizontal, PanelLeft, Search, Settings as Gear } from 'lucide-react';
import { useT, type TKey } from '../i18n';
import { accountName, fmtPercent, pickWindows, quotaLevel, rankedAccounts } from '../lib/format';
import { expressionFor, folderOf, groupSessions, sessionKey, type GroupId } from '../lib/status';
import { useData } from '../state/app';
import type { BoardSession, PaneRef } from '../types';
import { Menu } from './Menu';
import { Mark, Skeleton, StatusDot, Wordmark } from './ui';

/** Bottom of the sidebar: 5-hour quota per account, then Accounts and Settings (like Claude's profile row). */
function SidebarFoot({ compact }: { compact: boolean }) {
  const { t } = useT();
  const { dashboard } = useData();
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
                <span className="foot-name">{accountName(a)}</span>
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

const GROUP_TITLE: Record<GroupId, TKey> = {
  needs: 'sidebar.groupNeeds',
  running: 'sidebar.groupRunning',
  attention: 'sidebar.groupAttention',
  done: 'sidebar.groupDone',
};

export function Sidebar({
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
  onDragStart,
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
  onDragStart: (session: BoardSession, e: ReactMouseEvent) => void;
}) {
  const { t } = useT();
  const [query, setQuery] = useState('');
  const [doneOpen, setDoneOpen] = useState(false);
  const [menuFor, setMenuFor] = useState<string | null>(null);
  const groups = useMemo(() => groupSessions(sessions, query), [sessions, query]);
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
        {sessions.length > 0 && groups.length === 0 && (
          <p className="muted small sidebar-empty">{t('sidebar.noMatch', { q: query.trim() })}</p>
        )}
        {groups.map((g) => {
          const collapsible = g.id === 'done';
          const open = !collapsible || doneOpen || query.trim() !== '';
          return (
            <section key={g.id} className={`group group-${g.id}`}>
              <h2>
                {collapsible ? (
                  <button type="button" aria-expanded={open} onClick={() => setDoneOpen((v) => !v)}>
                    {t(GROUP_TITLE[g.id])} <span className="count">{g.sessions.length}</span>
                    <span aria-hidden="true">{open ? ' ⌄' : ' ›'}</span>
                  </button>
                ) : (
                  <>
                    {t(GROUP_TITLE[g.id])} <span className="count">{g.sessions.length}</span>
                  </>
                )}
              </h2>
              {open && (
                <ul>
                  {g.sessions.map((s) => {
                    const key = sessionKey(s);
                    const ref: PaneRef = { provider: s.provider, id: s.id };
                    const paneNo = paneNumbers.get(key);
                    const label = `${folderOf(s)} · ${s.title || t('sidebar.untitled')}`;
                    return (
                      <li key={key} className={`row${key === focusedKey ? ' current' : ''}`}>
                        <button
                          type="button"
                          className="row-main"
                          data-session-key={key}
                          aria-current={key === focusedKey ? 'true' : undefined}
                          title={label}
                          onMouseDown={(e) => onDragStart(s, e)}
                          onClick={() => onOpen(ref)}
                          onContextMenu={(e) => {
                            e.preventDefault();
                            setMenuFor(key);
                          }}
                          onKeyDown={(e) => {
                            if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
                              e.preventDefault();
                              setMenuFor(key);
                            }
                          }}
                        >
                          <GripVertical size={12} aria-hidden="true" className="grip" />
                          <StatusDot status={s.status} />
                          <span className="row-text">{label}</span>
                          <span className="sr-only">{t(`status.${s.status}`)}</span>
                          {paneNo !== undefined && <span className="pane-badge">{t('sidebar.paneBadge', { n: paneNo })}</span>}
                        </button>
                        <button
                          type="button"
                          className="icon-btn row-more"
                          aria-label={t('sidebar.rowMenu', { title: label })}
                          aria-haspopup="menu"
                          aria-expanded={menuFor === key}
                          onClick={() => setMenuFor(menuFor === key ? null : key)}
                        >
                          <MoreHorizontal size={14} aria-hidden="true" />
                        </button>
                        {menuFor === key && (
                          <Menu
                            label={t('sidebar.rowMenu', { title: label })}
                            align="right"
                            onClose={() => setMenuFor(null)}
                            items={[
                              { key: 'here', label: t('sidebar.openHere', { n: focusNo }), onSelect: () => onOpen(ref) },
                              {
                                key: 'new',
                                label: (
                                  <>
                                    <span className="menu-text">{t('sidebar.openNew')}</span>
                                    <kbd>Ctrl \</kbd>
                                  </>
                                ),
                                disabled: !canSplit && paneNo === undefined,
                                onSelect: () => onOpenNew(ref),
                              },
                            ]}
                          />
                        )}
                      </li>
                    );
                  })}
                </ul>
              )}
            </section>
          );
        })}
        {hiddenDone > 0 && <p className="muted small sidebar-empty">{t('sidebar.hiddenDone', { n: hiddenDone })}</p>}
      </div>
      <SidebarFoot compact={false} />
    </nav>
  );
}
