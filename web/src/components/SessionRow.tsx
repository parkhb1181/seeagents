import type { OpenAgent } from './AgentsButton';
import { SessionLabel } from './SessionLabel';
import { IconButton } from './common';
import { memo, type MouseEvent as ReactMouseEvent } from 'react';
import { Archive, ArchiveRestore, ChevronRight, MoreHorizontal, Rows2 } from 'lucide-react';
import { useT } from '../i18n';
import { fmtDuration, maskEmails } from '../lib/format';
import { displayTitle, sameTitle } from '../lib/title';
import { folderOf, orderSubagents, providerOfModel, sessionKey } from '../lib/status';
import { useSettings } from '../state/app';
import { api } from '../api';
import { MOD } from './Shortcuts';
import { phoneMode } from '../lib/phone';
import type { BoardSession, PaneRef, SessionMeta, SubagentSummary } from '../types';
import { SubagentTally } from './SubagentTally';
import type { SplitSide } from '../lib/layout';
import { Menu } from './Menu';
import { SessionNameInput, sessionMenuItems } from './SessionMenu';
import { useSessionContextMenu, type MenuAnchor } from './useSessionContextMenu';
import { archiveChange, restoreArchive } from '../lib/archive';
import { PrBadge, sessionPrs } from './PrBadge';
import { modelLabel } from './ModelCard';
import { AgentMark, ProviderMark, StatusDot } from './ui';

/** Subagents listed under their session, minus the ones that only repeat its title
 *  (Antigravity echoes the session's own request as an agent). */
function listedSubagents(subs: SubagentSummary[] = [], ...titles: string[]): SubagentSummary[] {
  return orderSubagents(subs).filter((a) => !titles.some((title) => sameTitle(a.description || a.agent_type, title)));
}

/** What a sidebar row can do; one stable object for all rows, so rows skip rendering. */
/**
 * The custom title a rename form saves, or null when nothing changed: leaving the field
 * as it was must not pin the current automatic title as a custom one. Empty clears it.
 */
export function renamedTitle(value: string, custom: string | undefined, auto: string): string | null {
  const next = value.trim();
  return next === (custom || auto) ? null : next;
}

export interface RowActions {
  open: (ref: PaneRef) => void;
  openAgent?: OpenAgent;
  openNew: (ref: PaneRef, side?: SplitSide) => void;
  organizePin?: (key: string) => void;
  movePin: (key: string, step: -1 | 1) => void;
  openWindow: (ref: PaneRef) => void;
  dragStart: (session: BoardSession, e: ReactMouseEvent) => void;
  rename: (key: string | null) => void;
  menu: (key: string | null, anchor?: MenuAnchor) => void;
  select: (key: string, e: ReactMouseEvent) => boolean;
  archiveSelected: () => void;
  folderError: (message: string) => void;
  update: (key: string, change: SessionMeta) => void;
  trash: (s: BoardSession) => void;
  /** The pointer rests on a row (null: it left): read its events ahead. */
  hover: (ref: PaneRef | null) => void;
  /** Open or close the subagent list under a session. */
  toggleSubs: (key: string) => void;
}

/** One subagent in the opened list: what it is, what it does now, how long it has run. */
function SubagentLine({ a, parent, onOpen }: { a: SubagentSummary; parent: BoardSession; onOpen: (button: HTMLButtonElement) => void }) {
  const { t, lang } = useT();
  const what = a.description || a.agent_type || t('sidebar.agent');
  const now = a.status === 'running' || a.status === 'needs' ? a.now_doing : '';
  return (
    <li className={`sb-sub st-${a.status}`} style={{ paddingLeft: `${Math.min(Math.max(a.depth - 1, 0), 3) * 12}px` }}>
      <button
        type="button"
        className="sb-sub-main"
        title={[a.agent_type, a.description, a.now_doing, a.model].filter(Boolean).join(' · ')}
        onClick={e => onOpen(e.currentTarget)}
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
  menuAnchor,
  selected,
  selectedCount,
  focusNo,
  canSplit,
  splitBelow,
  stack = false,
  place,
  pinZone,
  canMoveUp,
  canMoveDown,
  directionalSplit,
  dropBefore,
  dragging,
  hideSubagents = false,
  subsOpen,
  prs,
  actions,
}: {
  s: BoardSession;
  m: SessionMeta;
  unseen: boolean;
  current: boolean;
  /** Pane number badge (only when more than one pane is open). */
  paneNo: number | undefined;
  renaming: boolean;
  menuAnchor?: MenuAnchor;
  selected: boolean;
  selectedCount: number;
  /** Only read while the menu is open. */
  focusNo: number;
  canSplit: boolean;
  /** Phone: the "show below" button. */
  splitBelow: boolean;
  stack?: boolean;
  /** Drawn in the pinned section: a drop here puts the dragged session before this one. */
  pinZone: boolean;
  /** Its folder, where the row is not under it: a second line with the status in words. */
  place?: string;
  canMoveUp: boolean;
  canMoveDown: boolean;
  directionalSplit: boolean;
  /** A dragged session would land just above this row. */
  dropBefore: boolean;
  /** This row is being dragged. */
  dragging: boolean;
  hideSubagents?: boolean;
  subsOpen: boolean;
  /** Its pull requests, one address per line; default: the ones of this session alone. */
  prs?: string;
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
  // The backend already tidies prompt-derived names; provider/user names stay intact.
  const name = maskEmails(fullName, hideEmails);
  const path = maskEmails(s.cwd || folderOf(s), hideEmails);
  const label = maskEmails(`${fullName} · ${folderOf(s)}`, hideEmails);
  const hidden = Boolean(m.archived);
  const menuOpen = Boolean(menuAnchor);
  const context = useSessionContextMenu(actions.menu);
  const metadataItems = menuOpen ? sessionMenuItems(t, s, m, {
    update: change => actions.update(key, change),
    rename: () => actions.rename(key),
    reportLocalError: onPhone ? undefined : actions.folderError,
  }) : [];
  const openRef = (r: PaneRef) => actions.open(r);
  if (renaming) {
    return (
      <li className="row row-renaming">
        <SessionNameInput name={custom || s.title} onSave={value => {
          const title = renamedTitle(value, custom, s.title);
          if (title !== null) actions.update(key, { title });
        }} onClose={() => actions.rename(null)} />
      </li>
    );
  }
  const subs = hidden || hideSubagents ? [] : listedSubagents(s.subagents, s.title, name);
  // A phone opens no pages on the computer.
  const prList = onPhone ? '' : prs ?? sessionPrs(s, m).join('\n');
  const classes = [
    'row',
    current && 'current',
    selected && 'row-selected',
    unseen && 'unread',
    s.status === 'done' && !unseen && 'is-done',
    hidden && 'is-archived',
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
          title={`${name} · ${path}`}
          aria-description={path}
          {...context.bindings(key)}
          aria-expanded={menuOpen}
          aria-pressed={hidden ? undefined : selected}
          onMouseDown={stack ? undefined : (e) => { if (!e.shiftKey && !e.metaKey && !e.ctrlKey) actions.dragStart(s, e); }}
          onMouseEnter={() => actions.hover(ref)}
          onMouseLeave={() => actions.hover(null)}
          onClick={(e) => { if (menuOpen) actions.menu(null); if (!actions.select(key, e)) openRef(ref); }}
          onDoubleClick={(e) => { if (!e.shiftKey && !e.metaKey && !e.ctrlKey) actions.rename(key); }}
          onKeyDown={(e) => {
            if (context.onKeyDown(key, e)) return;
            if (e.key === 'F2') {
              e.preventDefault();
              actions.rename(key);
            }
          }}
        >
          <span className="status-slot" title={t(`status.${s.status}`)}>
            <StatusDot status={s.status} size={7} unseen={unseen} researching={s.researching} />
          </span>
          <SessionLabel title={name} titleClassName="row-text" project={place && `${place} · ${t(`status.${s.status}`)}`} />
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
                title={[s.provider === 'claude' ? 'Claude Code' : s.provider === 'codex' ? 'Codex' : 'Antigravity', modelLabel(null, s.provider, s.model), s.effort]
                  .filter(Boolean)
                  .join(' · ')}
              />
            </span>
          </span>
        </button>
        {prList && <PrBadge urls={prList} />}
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
              className="row-archive"
              label={`${hidden ? t('sidebar.unarchive') : t('sidebar.archive')} · ${label}`}
              title={hidden ? t('sidebar.unarchive') : t('sidebar.archive')}
              onClick={() => actions.update(key, hidden ? restoreArchive() : archiveChange(s))}
            >
              {hidden ? <ArchiveRestore size={14} aria-hidden="true" /> : <Archive size={14} aria-hidden="true" />}
            </IconButton>
          )}
          <IconButton
            className="row-more"
            label={t('sidebar.rowMenu', { title: label })} tooltip="none"
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            onClick={e => menuOpen ? actions.menu(null) : context.open(key, { element: e.currentTarget })}
          >
            <MoreHorizontal size={14} aria-hidden="true" />
          </IconButton>
        </span>
        {menuOpen && (
          <Menu
            label={t('sidebar.rowMenu', { title: label })}
            align={menuAnchor?.point ? "left" : "right"}
            anchor={menuAnchor}
            onClose={() => actions.menu(null)}
            items={[
              { key: 'here', label: stack ? t('phoneApp.openConversation') : t('sidebar.openHere', { n: focusNo }), onSelect: () => openRef(ref) },
              ...(!stack ? [{
                key: 'new',
                label: (
                  <>
                    <span className="menu-text">{t(directionalSplit ? 'a11y.right' : 'sidebar.openNew')}</span>
                    <kbd>{MOD} \</kbd>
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
                      onSelect: () => void api.focusWindow(s.provider, s.id).then(r => r.ok, () => false)
                        .then(ok => { if (!ok) actions.folderError(t('composer.focusFail')); }),
                    },
                  ]),
              { ...metadataItems[0], separator: true },
              ...(pinZone && actions.organizePin ? [{ key: 'organize-pin', label: t('pinGroups.move'), onSelect: () => actions.organizePin?.(key) }] : []),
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
              ...metadataItems.slice(1),
              ...(selected && selectedCount > 1 ? [{
                key: 'archive-selected', label: t('sidebar.archiveSelected', { n: selectedCount }), onSelect: actions.archiveSelected,
              }] : []),
              ...(onPhone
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
            className="sb-sub-sum subagent-summary"
            aria-expanded={subsOpen}
            aria-label={`${t('sidebar.subToggle', { title: name })}`}
            onClick={() => actions.toggleSubs(key)}
          >
            <span className="subagent-summary-line">
              <ChevronRight size={10} className="sb-sub-chev" aria-hidden="true" />
              <SubagentTally subs={subs} />
            </span>
          </button>
          {subsOpen && (
            <ul className="sb-sub-list" aria-label={t('dock.label')}>
              {subs.map((a) => (
                <SubagentLine key={a.agent_id} a={a} parent={s} onOpen={button => actions.openAgent ? actions.openAgent({ ...ref, agentId: a.agent_id }, button) : openRef(ref)} />
              ))}
            </ul>
          )}
        </li>
      )}
    </>
  );
});
