import { IconButton } from './common';
import { memo, type MouseEvent as ReactMouseEvent } from 'react';
import { ChevronRight, Eye, EyeOff, MoreHorizontal, Rows2 } from 'lucide-react';
import { useT } from '../i18n';
import { fmtDuration, maskEmails } from '../lib/format';
import { displayTitle, sameTitle } from '../lib/title';
import { folderOf, orderSubagents, providerOfModel, sessionKey } from '../lib/status';
import { useSettings } from '../state/app';
import { api } from '../api';
import { phoneMode } from '../lib/phone';
import type { BoardSession, PaneRef, SessionMeta, SubagentSummary } from '../types';
import { SubagentTally } from './SubagentTally';
import type { SplitSide } from '../lib/layout';
import { Menu } from './Menu';
import { AgentMark, ProviderMark, StatusDot } from './ui';

/** Subagents listed under their session, minus the ones that only repeat its title
 *  (Antigravity echoes the session's own request as an agent). */
function listedSubagents(subs: SubagentSummary[] = [], ...titles: string[]): SubagentSummary[] {
  return orderSubagents(subs).filter((a) => !titles.some((title) => sameTitle(a.description || a.agent_type, title)));
}

/** What a sidebar row can do; one stable object for all rows, so rows skip rendering. */
export interface RowActions {
  open: (ref: PaneRef) => void;
  openNew: (ref: PaneRef, side?: SplitSide) => void;
  movePin: (key: string, step: -1 | 1) => void;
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

export const SessionRow = memo(function SessionRow({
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
  stack = false,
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
  stack?: boolean;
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
  const onPhone = phoneMode() || stack;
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
          onMouseDown={stack ? undefined : (e) => actions.dragStart(s, e)}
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
          <IconButton
            className="row-split"
            label={t('sidebar.splitBelow', { title: label })}
            onClick={() => actions.openNew(ref)}
          >
            <Rows2 size={15} aria-hidden="true" />
          </IconButton>
        )}
        <span className="row-acts">
          {!onPhone && (
            <IconButton
              className="row-hide"
              label={`${hidden ? t('sidebar.unarchive') : t('sidebar.archive')} · ${label}`}
              title={hidden ? t('sidebar.unarchive') : t('sidebar.archive')}
              onClick={() => actions.update(key, { archived: !hidden, pinned: hidden ? m.pinned : false })}
            >
              {hidden ? <Eye size={14} aria-hidden="true" /> : <EyeOff size={14} aria-hidden="true" />}
            </IconButton>
          )}
          <IconButton
            className="row-more"
            label={t('sidebar.rowMenu', { title: label })} tooltip="none"
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            onClick={() => actions.menu(menuOpen ? null : key)}
          >
            <MoreHorizontal size={14} aria-hidden="true" />
          </IconButton>
        </span>
        {menuOpen && (
          <Menu
            label={t('sidebar.rowMenu', { title: label })}
            align="right"
            onClose={() => actions.menu(null)}
            items={[
              { key: 'here', label: stack ? t('phoneApp.openConversation') : t('sidebar.openHere', { n: focusNo }), onSelect: () => openRef(ref) },
              ...(!stack ? [{
                key: 'new',
                label: (
                  <>
                    <span className="menu-text">{t(directionalSplit ? 'a11y.right' : 'sidebar.openNew')}</span>
                    <kbd>Ctrl \</kbd>
                  </>
                ),
                disabled: !canSplit,
                onSelect: () => actions.openNew(ref),
              }] : []),
              ...(directionalSplit ? (['left', 'top', 'bottom'] as const).map(side => ({
                key: side, label: t(`a11y.${side}`), disabled: !canSplit, onSelect: () => actions.openNew(ref, side),
              })) : []),
              // A phone has no windows to open or bring forward.
              ...(onPhone || stack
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
                label: m.pinned ? t('sidebar.unpin') : t('sidebar.pin'),
                shortcut: 'p',
                onSelect: () => actions.update(key, m.pinned ? { pinned: false } : { pinned: true, archived: false, pinOrder: Date.now() }),
              },
              ...(pinZone ? [
                { key: 'move-up', label: t('a11y.movePinUp'), disabled: !canMoveUp, onSelect: () => actions.movePin(key, -1) },
                { key: 'move-down', label: t('a11y.movePinDown'), disabled: !canMoveDown, onSelect: () => actions.movePin(key, 1) },
              ] : []),
              {
                key: 'unread',
                label: unseen ? t('sidebar.markRead') : t('sidebar.markUnread'),
                shortcut: 'u',
                onSelect: () =>
                  actions.update(key, unseen ? { unread: false, seenAt: new Date().toISOString() } : { unread: true }),
              },
              { key: 'rename', label: t('sidebar.rename'), shortcut: 'r', onSelect: () => actions.rename(key) },
              {
                key: 'archive',
                separator: true,
                label: hidden ? t('sidebar.unarchive') : t('sidebar.archive'),
                shortcut: 'h',
                onSelect: () => actions.update(key, { archived: !hidden, pinned: hidden ? m.pinned : false }),
              },
              ...(onPhone || stack
                ? []
                : [{ key: 'trash', danger: true, label: t('sidebar.trash'), shortcut: 'd', onSelect: () => actions.trash(s) }]),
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
