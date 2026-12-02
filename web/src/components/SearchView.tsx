import { InlineError, EmptyState } from './common';
import { useEffect, useRef, useState } from 'react';
import { Search } from 'lucide-react';
import { api } from '../api';
import { maskEmails } from '../lib/format';
import { useSettings } from '../state/app';
import { useT } from '../i18n';
import type { PaneRef, SearchHit } from '../types';
import { ProviderMark, Skeleton } from './ui';
import { SEARCH_SEED_EVENT, takeSearchSeed } from './LibraryNav';
import { errText, useDateFmt } from './libraryFormat';
import { folderName } from '../lib/terminals';

export function SearchView({ onOpenSession }: { onOpenSession: (ref: PaneRef) => void }) {
  const { t } = useT();
  const fmt = useDateFmt();
  const { settings } = useSettings();
  const [q, setQ] = useState(takeSearchSeed);
  const [result, setResult] = useState<{ query: string; hits: SearchHit[] } | null>(null);
  const hits = result?.query === q.trim() ? result.hits : null;
  const [partial, setPartial] = useState(false);
  const [indexing, setIndexing] = useState(false);
  const [retry, setRetry] = useState(0);
  const [polls, setPolls] = useState(0);
  const MAX_INDEX_POLLS = 6;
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
      setIndexing(false);
      setBusy(false);
      setError(null);
      return;
    }
    let live = true;
    setBusy(true);
    const id = setTimeout(() => {
      api.search(query).then(
        (page) => {
          if (!live) return;
          setResult({ query, hits: page.hits });
          setPartial(page.partial);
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
  }, [q, retry]);
  useEffect(() => {
    if (!indexing || busy || polls >= MAX_INDEX_POLLS) return;
    const id = setTimeout(() => { setPolls(v => v + 1); setRetry(v => v + 1); }, 5000);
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
      {indexing && polls < MAX_INDEX_POLLS && <p className="muted small" role="status">{t('palette.indexing')}</p>}
      {indexing && polls >= MAX_INDEX_POLLS && !busy && <p className="muted small">{t('library.indexPaused')} <button type="button" className="link-btn" onClick={() => { setPolls(0); setRetry(v => v + 1); }}>{t('common.retry')}</button></p>}
      {error && <InlineError>{t('common.failed', { msg: error })} <button type="button" className="link-btn" onClick={() => { setPolls(0); setRetry(v => v + 1); }}>{t('common.retry')}</button></InlineError>}
      {busy && hits === null && <Skeleton lines={4} />}
      {hits && hits.length === 0 && !busy && <EmptyState>{t('library.noResults', { q: q.trim() })}</EmptyState>}
      {hits && hits.length > 0 && (
        <ul className="library-list" aria-busy={busy}>
          {hits.map((h) => (
            <li key={`${h.provider}:${h.id}`}>
              <button type="button" className="library-row" onClick={() => onOpenSession({ provider: h.provider, id: h.id })}>
                <span className="library-row-top">
                  <ProviderMark provider={h.provider} />
                  <span className="library-title">{h.title || t('sidebar.untitled')}</span>
                  <span className="muted small">{folderName(maskEmails(h.cwd, settings.privacy.mask))} · {fmt.format(new Date(h.updated_at))}</span>
                </span>
                {h.snippet && <span className="library-snippet">
                  <span className="muted">{h.role === 'user' ? t('library.you') : t('library.agent')}: </span>
                  {h.snippet}
                  {h.matches > 1 && <span className="muted"> {t('library.more', { n: h.matches - 1 })}</span>}
                </span>}
              </button>
            </li>
          ))}
        </ul>
      )}
      {hits && partial && <p className="muted small">{t('library.partial')}</p>}
      {hits === null && !busy && <p className="muted small">{t('library.searchHint')}</p>}
    </>
  );
}
