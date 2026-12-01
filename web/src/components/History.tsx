import { useEffect, useState } from 'react';
import { ChevronRight, History as HistoryIcon } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { dateFormat, maskEmails } from '../lib/format';
import { useSessionMeta, useSettings } from '../state/app';
import type { HistoryItem, PaneRef } from '../types';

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

  useEffect(() => {
    if (!show) return;
    let live = true;
    const id = setTimeout(
      () => {
        api.getHistory(query.trim()).then(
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
  }, [show, query, searching]);

  const rows = (items ?? []).filter((i) => !hide.has(`${i.provider}:${i.id}`));
  const dateFmt = dateFormat(lang, { month: 'short', day: 'numeric' });

  return (
    <section className="group group-history">
      <h2>
        <button type="button" aria-expanded={show} title={t('sidebar.historyHint')} onClick={() => setOpen((v) => !v)}>
          <HistoryIcon size={12} aria-hidden="true" />
          <span className="group-title">{t('sidebar.history')}</span>
          {items && <span className="count">{rows.length < total ? total : rows.length}</span>}
          <ChevronRight size={12} className="group-chev" aria-hidden="true" />
        </button>
      </h2>
      {show && (
        <>
          {error && <p className="inline-error small sidebar-empty">{t('sidebar.historyError')}</p>}
          {!error && items && rows.length === 0 && <p className="muted small sidebar-empty">{t('sidebar.historyEmpty')}</p>}
          <ul>
            {rows.map((item) => {
              const key = `${item.provider}:${item.id}`;
              const ref: PaneRef = { provider: item.provider, id: item.id };
              const name = meta[key]?.title?.trim() || item.title || t('sidebar.untitled');
              const label = maskEmails(`${item.folder ?? item.provider} · ${name}`, hideEmails);
              const paneNo = paneNumbers.get(key);
              return (
                <li key={key} className="row">
                  <button
                    type="button"
                    className="row-main"
                    title={`${label}\n${maskEmails(item.cwd, hideEmails)}`}
                    onClick={(e) => (e.metaKey || e.ctrlKey ? onOpenNew(ref) : onOpen(ref))}
                  >
                    <span className={`prov-tag prov-${item.provider}`} aria-hidden="true">
                      {item.provider === 'claude' ? 'C' : 'X'}
                    </span>
                    <span className="row-text">{label}</span>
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
          {total > (items?.length ?? 0) && <p className="muted small sidebar-empty">{t('sidebar.historyMore', { n: total - (items?.length ?? 0) })}</p>}
        </>
      )}
    </section>
  );
}
