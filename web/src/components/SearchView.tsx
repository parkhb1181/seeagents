import { InlineError, EmptyState } from './common';
import { useEffect, useRef, useState } from 'react';
import { Search } from 'lucide-react';
import { api } from '../api';
import { maskEmails } from '../lib/format';
import { sessionKey } from '../lib/status';
import { useSettings } from '../state/app';
import { useT } from '../i18n';
import type { PaneRef, SearchHit } from '../types';
import { ProviderMark, Skeleton } from './ui';
import { SEARCH_SEED_EVENT, takeSearchSeed } from './LibraryNav';
import { errText, useDateFmt } from './libraryFormat';
import { folderName } from '../lib/terminals';

export function SearchView({ onOpenSession }: { onOpenSession: (ref: PaneRef, message?: string) => void }) {
  const { t } = useT();
  const fmt = useDateFmt();
  const { settings } = useSettings();
  const [q, setQ] = useState(takeSearchSeed);
  const [result, setResult] = useState<{ query: string; hits: SearchHit[] } | null>(null);
  const hits = result?.query === q.trim() ? result.hits : null;
  const [partial, setPartial] = useState(false);
  const [more, setMore] = useState(false);
  const [indexing, setIndexing] = useState(false);
  const [retry, setRetry] = useState(0);
  const [polls, setPolls] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    input.current?.focus();
    const reseed = () => { setPolls(0); setQ(takeSearchSeed()); setRetry(v => v + 1); input.current?.focus(); };
    window.addEventListener(SEARCH_SEED_EVENT, reseed);
    return () => window.removeEventListener(SEARCH_SEED_EVENT, reseed);
  }, []);
  useEffect(() => {
    const query = q.trim();
    if (query.length < 2) {
      setResult(null);
      setPartial(false);
      setMore(false);
      setIndexing(false);
      setBusy(false);
      setError(null);
      return;
    }
    let live = true;
    setBusy(true);
    const id = setTimeout(() => {
      api.search(query, undefined, polls === 0).then(
        (page) => {
          if (!live) return;
          if (polls && page.indexing) return;
          // Use the finished pass for content, keeping surviving rows ahead of new ones.
          setResult(prev => {
            if (!polls || prev?.query !== query) return { query, hits: page.hits };
            const order = new Map(prev.hits.map((h, i) => [sessionKey(h), i]));
            const rank = (h: SearchHit) => order.get(sessionKey(h)) ?? order.size;
            return { query, hits: [...page.hits].sort((a, b) => rank(a) - rank(b)) };
          });
          setPartial(page.partial);
          setMore(Boolean(page.more));
          setIndexing(Boolean(page.indexing));
          setError(null);
        },
        (e) => { if (live) { setError(errText(e)); setIndexing(false); } },
      ).finally(() => live && setBusy(false));
    }, 300);
    return () => {
      live = false;
      clearTimeout(id);
    };
  }, [q, retry, polls]);
  useEffect(() => {
    if (!indexing || busy) return;
    const id = setTimeout(() => setPolls(v => v + 1), 5000);
    return () => clearTimeout(id);
  }, [indexing, busy, polls, retry]);
  return (
    <>
      <div className="search library-search">
        <Search size={14} aria-hidden="true" />
        <input
          ref={input}
          type="search"
          value={q}
          placeholder={t('library.searchPlaceholder')}
          aria-label={t('library.search')}
          onChange={(e) => { setPolls(0); setQ(e.target.value); }}
        />
      </div>
      <p className="muted small">{t('palette.filters')}</p>
      {error && <InlineError>{t('common.failed', { msg: error })} <button type="button" className="link-btn" onClick={() => { setPolls(0); setRetry(v => v + 1); }}>{t('common.retry')}</button></InlineError>}
      {busy && hits === null && <Skeleton lines={4} />}
      {hits && hits.length === 0 && !indexing && !busy && !error && <EmptyState>{t('library.noResults', { q: q.trim() })}</EmptyState>}
      {hits && hits.length > 0 && (
        <ul className="library-list" aria-busy={busy}>
          {hits.map((h) => (
            <li key={sessionKey(h)}>
              <button type="button" className="library-row" onClick={() => onOpenSession({ provider: h.provider, id: h.id }, h.message)}>
                <span className="library-row-top">
                  <ProviderMark provider={h.provider} />
                  <span className="library-title">{maskEmails(h.title || t('sidebar.untitled'), settings.privacy.mask)}</span>
                  <span className="muted small">{folderName(maskEmails(h.cwd, settings.privacy.mask))} · {fmt.format(new Date(h.updated_at))}</span>
                </span>
                {h.snippet && <span className="library-snippet">
                  <span className="muted">{h.role === 'user' ? t('library.you') : t('library.agent')}: </span>
                  <span className="library-snippet-text">{maskEmails(h.snippet, settings.privacy.mask)}</span>
                  {h.matches > 1 && <span className="muted"> {t('library.more', { n: h.matches - 1 })}</span>}
                </span>}
              </button>
            </li>
          ))}
        </ul>
      )}
      {indexing && <p className="muted small" role="status">{t('palette.indexing')}</p>}
      {hits && more && <p className="muted small">{t('library.moreSessions', { n: hits.length })}</p>}
      {hits && partial && <p className="muted small">{t('library.partial')}</p>}
      {hits === null && !busy && <p className="muted small">{t('library.searchHint')}</p>}
    </>
  );
}
