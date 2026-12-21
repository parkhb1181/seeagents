import { SessionLabel } from './SessionLabel';
import { IconButton, InlineError, EmptyState } from './common';
import { useEffect, useState } from 'react';
import { ChevronRight, Folder, History as HistoryIcon, MoreHorizontal } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { dateFormat, maskEmails } from '../lib/format';
import { FolderHeading, type ChangeFolder, type FolderMode } from './FolderHeading';
import { Menu } from './Menu';
import { SessionNameInput, sessionMenuItems, openSessionFolder } from './SessionMenu';
import { useSessionContextMenu, type MenuAnchor } from './useSessionContextMenu';
import { Dialog, ProviderMark } from './ui';
import { projectKey, sessionKey } from '../lib/status';
import { phoneMode } from '../lib/phone';
import { useSessionMeta, useSettings } from '../state/app';
import type { HistoryItem, PaneRef } from '../types';

const PAGE_SIZE = 60;
const HISTORY_LIMIT = 200; // Server cap in board/history.rs.
const DEBOUNCE_MS = 250;

/** "Past sessions": sessions last active more than 30 days ago. */
export function PastSessions({
  query,
  active = true,
  stack = false,
  hide, folder, folderModes, onFolderChange,
  paneNumbers,
  onOpen,
  onOpenNew,
}: {
  query: string;
  active?: boolean;
  stack?: boolean;
  /** Session keys already listed above (on the board). */
  hide: Set<string>;
  folder?: string;
  folderModes?: Record<string, FolderMode>;
  onFolderChange?: ChangeFolder;
  paneNumbers: Map<string, number>;
  onOpen: (ref: PaneRef) => void;
  onOpenNew: (ref: PaneRef) => void;
}) {
  const { t } = useT();
  const { settings: { privacy, sidebarHideAgentRuns = false } } = useSettings();
  const hideEmails = privacy.mask || privacy.redactSecrets;
  const [open, setOpen] = useState(false);
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set());
  const [result, setResult] = useState<{ hideAgentRuns: boolean; items: HistoryItem[] } | null>(null);
  const items = result?.hideAgentRuns === sidebarHideAgentRuns ? result.items : null;
  const [total, setTotal] = useState(0);
  const [error, setError] = useState(false);
  const searching = query.trim() !== '';
  const show = open || searching;
  // Local session mode: a phone may not search past sessions (the desktop refuses it).
  const refused = phoneMode() && privacy.localSessionsOnly;

  const limit = Math.min(PAGE_SIZE + hide.size, HISTORY_LIMIT);
  useEffect(() => {
    if (!show || !active || refused) return;
    let live = true;
    const id = setTimeout(
      () => {
        api.getHistory(query.trim(), limit, true, folder, folderModes && Object.keys(folderModes).filter(key => folderModes[key]), sidebarHideAgentRuns).then(
          (page) => {
            if (!live) return;
            setResult({ hideAgentRuns: sidebarHideAgentRuns, items: page.items });
            setTotal(page.total);
            setError(false);
          },
          () => { if (live) { setResult(null); setError(true); } },
        );
      },
      searching ? DEBOUNCE_MS : 0,
    );
    return () => {
      live = false;
      clearTimeout(id);
    };
  }, [show, active, refused, query, searching, limit, folder, folderModes, sidebarHideAgentRuns]);

  const visible = (items ?? []).filter(i => !hide.has(sessionKey(i)) && (folder || !folderModes?.[projectKey(i.cwd, i.folder || i.provider)]));
  const rows = visible.slice(0, PAGE_SIZE);
  const projects = new Map<string, HistoryItem[]>();
  for (const item of rows) {
    const key = projectKey(item.cwd, item.folder || item.provider);
    const group = projects.get(key) ?? [];
    group.push(item);
    projects.set(key, group);
  }
  const fetched = items?.length ?? 0;
  const excluded = fetched - visible.length;
  const countKnown = fetched === total || excluded === hide.size;
  const count = countKnown ? total - excluded : visible.length;

  if (refused) return null;
  return (
    <section className="group group-history">
      <h2>
        <button type="button" aria-expanded={show} title={t('sidebar.historyHint')} onClick={() => setOpen((v) => !v)}>
          <HistoryIcon size={12} aria-hidden="true" />
          <span className="group-title">{t('sidebar.history')}</span>
          {items && <span className="count">{count}{!countKnown && '+'}</span>}
          <ChevronRight size={12} className="group-chev" aria-hidden="true" />
        </button>
      </h2>
      {show && (
        <>
          {error && <InlineError className="small sidebar-empty" announce={false}>{t('sidebar.historyError')}</InlineError>}
          {!error && items && countKnown && rows.length === 0 && <EmptyState className="muted small sidebar-empty">{t('sidebar.historyEmpty')}</EmptyState>}
          {[...projects].map(([key, group]) => (
            <section key={key} className="history-project project-group">
              {!folder && onFolderChange ? <FolderHeading folderKey={key} title={maskEmails(group[0].folder ?? group[0].provider, hideEmails)}
                open={!collapsed.has(key)} onChange={onFolderChange} onToggle={() => setCollapsed(prev => {
                  const next = new Set(prev); if (next.has(key)) next.delete(key); else next.add(key); return next;
                })} /> : !folder && (
              <h3 title={maskEmails(key, hideEmails)}>
                <Folder size={12} aria-hidden="true" />
                <span className="group-title">{maskEmails(group[0].folder ?? group[0].provider, hideEmails)}</span>
              </h3>)}
              {!collapsed.has(key) && <ul>
                {group.map(item => <HistorySessionRow key={sessionKey(item)} item={item} stack={stack} grouped paneNo={paneNumbers.get(sessionKey(item))} onOpen={onOpen} onOpenNew={onOpenNew} />)}
              </ul>}
            </section>
          ))}
          {items && !error && (countKnown ? count > rows.length && <p className="muted small sidebar-empty">{t('sidebar.historyMore', { n: count - rows.length })}</p>
            : <p className="muted small sidebar-empty">{t('sidebar.historyLimited')}</p>)}
        </>
      )}
    </section>
  );
}

/** History and archive fallback rows use the same metadata actions as board rows. */
export function HistorySessionRow({ item, paneNo, onOpen, onOpenNew, stack = false, grouped = false }: {
  item: HistoryItem;
  stack?: boolean;
  /** The enclosing history section already names the project. */
  grouped?: boolean;
  paneNo: number | undefined;
  onOpen: (ref: PaneRef) => void;
  onOpenNew: (ref: PaneRef) => void;
}) {
  const { t, lang } = useT();
  const { meta, update } = useSessionMeta();
  const { settings: { privacy } } = useSettings();
  const [anchor, setAnchor] = useState<MenuAnchor>();
  const [renaming, setRenaming] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const key = sessionKey(item);
  const m = meta[key] ?? {};
  const ref: PaneRef = { provider: item.provider, id: item.id };
  const name = m.title?.trim() || item.title || t('sidebar.untitled');
  const hideEmails = privacy.mask || privacy.redactSecrets;
  const project = maskEmails(item.folder ?? item.provider, hideEmails);
  const path = maskEmails(item.cwd || item.folder || item.provider, hideEmails);
  const label = maskEmails(`${name} · ${item.folder ?? item.provider}`, hideEmails);
  const context = useSessionContextMenu((_, next) => setAnchor(next));
  const date = new Date(item.updated_at);
  const dateLabel = Number.isFinite(date.getTime()) ? dateFormat(lang, { month: 'short', day: 'numeric' }).format(date) : '';
  return (
    <li className={`row${m.archived ? ' is-archived' : ''}`}>
      {renaming ? <SessionNameInput name={name} onSave={title => update(key, { title })} onClose={() => setRenaming(false)} /> :
      <button type="button" className="row-main" data-session-key={key} title={`${maskEmails(name, hideEmails)} · ${path}`} aria-description={path}
        {...context.bindings(key)} aria-expanded={Boolean(anchor)}
        onKeyDown={e => { if (!context.onKeyDown(key, e) && e.key === 'F2') { e.preventDefault(); setRenaming(true); } }}
        onClick={e => { setAnchor(undefined); if (!stack && (e.metaKey || e.ctrlKey)) onOpenNew(ref); else onOpen(ref); }}>
        <ProviderMark provider={item.provider} size={12} />
        <SessionLabel title={maskEmails(name, hideEmails)} project={grouped ? undefined : project} titleClassName="row-text" />
        <span className="row-end">
          {paneNo !== undefined ? <span className="pane-badge">{t('sidebar.paneBadge', { n: paneNo })}</span> :
            <span className="row-date muted small">{dateLabel}</span>}
        </span>
      </button>}
      <span className="row-acts">
        <IconButton label={t('sidebar.rowMenu', { title: label })} tooltip="none" aria-haspopup="menu" aria-expanded={Boolean(anchor)}
          onClick={e => anchor ? setAnchor(undefined) : context.open(key, { element: e.currentTarget })}>
          <MoreHorizontal size={14} aria-hidden="true" />
        </IconButton>
      </span>
      {anchor && <Menu anchor={anchor} align={anchor.point ? 'left' : 'right'} label={t('sidebar.rowMenu', { title: label })} onClose={() => setAnchor(undefined)} items={[
        { key: 'open', label: t(stack ? 'phoneApp.openConversation' : 'tabs.openSession'), onSelect: () => onOpen(ref) },
        ...(!stack ? [{ key: 'new', label: t('sidebar.openNew'), onSelect: () => onOpenNew(ref) }] : []),
        ...sessionMenuItems(t, item, m, {
          update: change => update(key, change),
          rename: () => setRenaming(true),
          openFolder: phoneMode() || stack ? undefined : () => openSessionFolder(item, setError),
        }),
      ]} />}
      {error && <Dialog title={t('sidebar.openFolder')} onClose={() => setError(null)}><InlineError>{error}</InlineError></Dialog>}
    </li>
  );
}
