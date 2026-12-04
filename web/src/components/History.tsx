import { SessionLabel } from './SessionLabel';
import { ProviderMark } from './ui';
import { InlineError, EmptyState } from './common';
import { useEffect, useState } from 'react';
import { ChevronRight, Folder, History as HistoryIcon } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { dateFormat, maskEmails } from '../lib/format';
import { useSessionMeta, useSettings } from '../state/app';
import type { HistoryItem, PaneRef } from '../types';

const PAGE_SIZE = 60;
const HISTORY_LIMIT = 200; // Server cap in board/history.rs.
const DEBOUNCE_MS = 250;

/** "Past sessions": every session on this computer, not only the board's last day. */
export function PastSessions({
  query,
  hide,
  paneNumbers,
  onOpen,
  onOpenNew,
}: {
  query: string;
  /** Session keys already listed above (on the board). */
  hide: Set<string>;
  paneNumbers: Map<string, number>;
  onOpen: (ref: PaneRef) => void;
  onOpenNew: (ref: PaneRef) => void;
}) {
  const { t, lang } = useT();
  const { meta } = useSessionMeta();
  const { settings: { privacy } } = useSettings();
  const hideEmails = privacy.mask || privacy.redactSecrets;
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<HistoryItem[] | null>(null);
  const [total, setTotal] = useState(0);
  const [error, setError] = useState(false);
  const searching = query.trim() !== '';
  const show = open || searching;

  const limit = Math.min(PAGE_SIZE + hide.size, HISTORY_LIMIT);
  useEffect(() => {
    if (!show) return;
    let live = true;
    const id = setTimeout(
      () => {
        api.getHistory(query.trim(), limit).then(
          (page) => {
            if (!live) return;
            setItems(page.items);
            setTotal(page.total);
            setError(false);
          },
          () => live && setError(true),
        );
      },
      searching ? DEBOUNCE_MS : 0,
    );
    return () => {
      live = false;
      clearTimeout(id);
    };
  }, [show, query, searching, limit]);

  const visible = (items ?? []).filter(i => !hide.has(`${i.provider}:${i.id}`));
  const rows = visible.slice(0, PAGE_SIZE);
  const projects = new Map<string, HistoryItem[]>();
  for (const item of rows) {
    const key = item.cwd || item.folder || item.provider;
    const group = projects.get(key) ?? [];
    group.push(item);
    projects.set(key, group);
  }
  const fetched = items?.length ?? 0;
  const excluded = fetched - visible.length;
  const countKnown = fetched === total || excluded === hide.size;
  const count = countKnown ? total - excluded : visible.length;
  const dateFmt = dateFormat(lang, { month: 'short', day: 'numeric' });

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
            <section key={key} className="history-project">
              <h3 title={maskEmails(key, hideEmails)}>
                <Folder size={12} aria-hidden="true" />
                <span className="group-title">{maskEmails(group[0].folder ?? group[0].provider, hideEmails)}</span>
              </h3>
              <ul>
                {group.map((item) => {
                  const key = `${item.provider}:${item.id}`;
                  const ref: PaneRef = { provider: item.provider, id: item.id };
                  const name = meta[key]?.title?.trim() || item.title || t('sidebar.untitled');
                  const project = maskEmails(item.folder ?? item.provider, hideEmails);
                  const label = maskEmails(`${name} · ${project}`, hideEmails);
                  const paneNo = paneNumbers.get(key);
                  return (
                    <li key={key} className="row">
                      <button
                        type="button"
                        className="row-main"
                        title={`${label}\n${maskEmails(item.cwd, hideEmails)}`}
                        onClick={(e) => (e.metaKey || e.ctrlKey ? onOpenNew(ref) : onOpen(ref))}
                      >
                        <ProviderMark provider={item.provider} size={12} />
                        <SessionLabel title={maskEmails(name, hideEmails)} project={project} titleClassName="row-text" />
                        {paneNo !== undefined ? (
                          <span className="pane-badge">{t('sidebar.paneBadge', { n: paneNo })}</span>
                        ) : (
                          <span className="row-date muted small">{dateFmt.format(new Date(item.updated_at))}</span>
                        )}
                      </button>
                    </li>
                  );
                })}
              </ul>
            </section>
          ))}
          {items && !error && (countKnown ? count > rows.length && <p className="muted small sidebar-empty">{t('sidebar.historyMore', { n: count - rows.length })}</p>
            : <p className="muted small sidebar-empty">{t('sidebar.historyLimited')}</p>)}
        </>
      )}
    </section>
  );
}
