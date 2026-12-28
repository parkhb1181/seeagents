import { useEffect, useState } from 'react';
import { Search } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { dateFormat, maskEmails } from '../lib/format';
import { sessionKey } from '../lib/status';
import { useSettings } from '../state/app';
import type { HistoryPage, PaneRef } from '../types';
import { EmptyState, InlineError } from './common';
import { Dialog, ProviderMark } from './ui';
import './FindSession.css';

const LIMIT = 100;

/** Every session on this computer, whichever app it was started in: pick one to go on with it here. */
export function FindSession({ onOpen, onClose }: { onOpen: (ref: PaneRef) => void; onClose: () => void }) {
  const { t, lang } = useT();
  const { settings: { privacy, sessionMeta, sidebarHideAgentRuns = false } } = useSettings();
  const [query, setQuery] = useState('');
  const [page, setPage] = useState<(HistoryPage & { q: string }) | 'failed'>();
  const q = query.trim();
  useEffect(() => {
    let live = true;
    const timer = setTimeout(() => {
      api.getHistory(q, LIMIT, false, undefined, undefined, sidebarHideAgentRuns).then(
        next => { if (live) setPage({ ...next, q }); },
        () => { if (live) setPage('failed'); },
      );
    }, q ? 250 : 0);
    return () => { live = false; clearTimeout(timer); };
  }, [q, sidebarHideAgentRuns]);
  const hide = privacy.mask || privacy.redactSecrets;
  const items = page && page !== 'failed' ? page.items : [];
  return (
    <Dialog title={t('findSession.open')} onClose={onClose}>
      <div className="find-session">
        <div className="search">
          <Search size={16} aria-hidden="true" />
          <input data-dialog-initial type="search" aria-label={t('findSession.placeholder')} placeholder={t('findSession.placeholder')}
            value={query} onChange={e => setQuery(e.target.value)} />
        </div>
        {!page && <p className="muted small" role="status">{t('common.loading')}</p>}
        {page === 'failed' && <InlineError>{t('findSession.failed')}</InlineError>}
        {page && page !== 'failed' && !items.length && <EmptyState role="status">{page.q !== q ? t('common.loading') : q ? t('findSession.noMatch', { q }) : t('findSession.none')}</EmptyState>}
        {items.length > 0 && <ul>
          {items.map(item => {
            const name = sessionMeta?.[sessionKey(item)]?.title?.trim() || item.title || t('sidebar.untitled');
            const date = new Date(item.updated_at);
            return (
              <li key={sessionKey(item)}>
                <button type="button" title={maskEmails(item.cwd, hide)} onClick={() => { onClose(); onOpen({ provider: item.provider, id: item.id }); }}>
                  <ProviderMark provider={item.provider} size={14} />
                  <span className="find-title">{maskEmails(name, hide)}</span>
                  <span className="find-folder">{maskEmails(item.folder ?? '', hide)}</span>
                  <span className="find-date">{Number.isFinite(date.getTime()) ? dateFormat(lang, { year: '2-digit', month: 'numeric', day: 'numeric' }).format(date) : ''}</span>
                </button>
              </li>
            );
          })}
        </ul>}
        {page && page !== 'failed' && page.total > items.length && items.length > 0 &&
          <p className="muted small">{t('findSession.count', { n: items.length, total: page.total })}</p>}
      </div>
    </Dialog>
  );
}
