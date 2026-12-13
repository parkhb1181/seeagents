import { EmptyState } from './common';
import { useEffect, useState } from 'react';
import { Search } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import type { Artifact, PaneRef } from '../types';
import { ProviderMark, ListState } from './ui';
import { useDateFmt } from './libraryFormat';
import { FileActions } from './FileActions';

export function ArtifactsView({ onOpenSession }: { onOpenSession: (ref: PaneRef) => void }) {
  const { t } = useT();
  const fmt = useDateFmt();
  const [list, setList] = useState<Artifact[] | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [filter, setFilter] = useState('');
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    setList(null);
    setError(null);
    api.getArtifacts(14).then(
      (data) => { if (active) setList(data); },
      (e: unknown) => { if (active) setError(e ?? new Error('error')); },
    );
    return () => { active = false; };
  }, [attempt]);
  const shown = (list ?? []).filter((a) => {
    const f = filter.trim().toLowerCase();
    return !f || a.path.toLowerCase().includes(f) || a.session_title.toLowerCase().includes(f);
  });
  if (error || !list?.length) return (
    <ListState error={error} errorKey="library.artifactsError" loading={!list} title={t('library.noArtifacts')} body={t('library.noArtifactsBody')}
      slow onRetry={() => setAttempt((n) => n + 1)} />
  );
  return (
    <>
      <p className="muted small">{t('library.artifactsHint')}</p>
      <div className="search library-search">
        <Search size={14} aria-hidden="true" />
        <input type="search" value={filter} placeholder={t('library.filter')} aria-label={t('library.filter')} onChange={(e) => setFilter(e.target.value)} />
      </div>
      {shown.length === 0 && <EmptyState role="status">{t('library.artifactsNoMatch', { q: filter.trim() })}</EmptyState>}
      <ul className="library-list">
        {shown.map((a) => (
          <li key={a.path} className={`library-item${a.exists ? '' : ' gone'}`}>
            <span className="library-row-top">
              <ProviderMark provider={a.provider} />
              <span className="library-title" title={a.path}>{a.name}</span>
              <span className={`tag tag-${a.action}`}>{t(`library.action.${a.action}` as const)}</span>
              {!a.exists && <span className="tag">{t('library.missing')}</span>}
              <span className="grow" />
              <FileActions path={a.path} exists={a.exists} />
            </span>
            <span className="muted small library-path">{a.path}</span>
            <button type="button" className="link-btn small" onClick={() => onOpenSession({ provider: a.provider, id: a.session_id })}>
              {a.session_title || t('sidebar.untitled')} · {fmt.format(new Date(a.at))}
            </button>
          </li>
        ))}
      </ul>
    </>
  );
}
