import { EmptyState, IconButton } from './common';
import { useEffect, useState } from 'react';
import { MessageSquarePlus, Search } from 'lucide-react';
import { api } from '../api';
import { useSettings } from '../state/app';
import { useT } from '../i18n';
import type { ArtifactPage, BoardProvider, PaneRef } from '../types';
import { ProviderMark, ListState, Skeleton } from './ui';
import { useDateFmt } from './libraryFormat';
import { FileActions } from './FileActions';
import { Menu } from './Menu';
import { agentNames } from '../lib/conversations';

function UseIn({ onPick }: { onPick: (provider: BoardProvider) => void }) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const { providers } = useSettings().settings;
  const offered = (Object.keys(agentNames) as BoardProvider[]).filter(p => providers[p]);
  if (!offered.length) return null;
  return (
    <span className="library-use">
      <IconButton label={t('library.useIn')} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(v => !v)}>
        <MessageSquarePlus size={14} aria-hidden="true" />
      </IconButton>
      {open && <Menu label={t('library.useIn')} align="right" onClose={() => setOpen(false)}
        items={offered.map(p => ({ key: p, label: <><ProviderMark provider={p} size={14} /> {agentNames[p]}</>, onSelect: () => onPick(p) }))} />}
    </span>
  );
}

export function ArtifactsView({ onOpenSession, onUse }: { onOpenSession: (ref: PaneRef) => void; /** Start a session with this file in another agent. */ onUse?: (provider: BoardProvider, file: { path: string; cwd: string }) => void }) {
  const { t } = useT();
  const fmt = useDateFmt();
  const [page, setPage] = useState<ArtifactPage | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [filter, setFilter] = useState('');
  // The server's answer for one filter, asked only when the list loaded is cut.
  const [found, setFound] = useState<{ q: string; page?: ArtifactPage; error?: unknown } | null>(null);
  const [attempt, setAttempt] = useState(0);
  const retry = () => setAttempt((n) => n + 1);
  useEffect(() => {
    let active = true;
    setPage(null);
    setFound(null);
    setError(null);
    api.getArtifacts(14).then(
      (data) => { if (active) setPage(data); },
      (e: unknown) => { if (active) setError(e ?? new Error('error')); },
    );
    return () => { active = false; };
  }, [attempt]);
  const q = filter.trim();
  const cut = !!page && page.total > page.items.length;
  useEffect(() => {
    if (!q || !cut) return;
    let active = true;
    const id = setTimeout(() => {
      api.getArtifacts(14, q).then(
        (data) => { if (active) setFound({ q, page: data }); },
        (e: unknown) => { if (active) setFound({ q, error: e ?? new Error('error') }); },
      );
    }, 300);
    return () => { active = false; clearTimeout(id); };
  }, [q, cut]);
  if (error || !page || (!page.items.length && !page.partial)) return (
    <ListState error={error} errorKey="library.artifactsError" loading={!page} title={t('library.noArtifacts')} body={t('library.noArtifactsBody')}
      slow onRetry={retry} />
  );
  const answer = q && cut && found?.q === q ? found : null;
  const waiting = !!q && cut && !answer;
  const listed = q ? answer?.page : page;
  const shown = listed?.items ?? page.items.filter((a) => {
    const plain = (text: string) => text.toLowerCase().replace(/\\/g, '/');
    return [a.path, a.session_title].some(text => plain(text).includes(plain(q)));
  });
  return (
    <>
      <p className="muted small">{t('library.artifactsHint')}</p>
      <div className="search library-search">
        <Search size={14} aria-hidden="true" />
        <input type="search" value={filter} placeholder={t('library.filter')} aria-label={t('library.filter')} onChange={(e) => setFilter(e.target.value)} />
      </div>
      {listed && listed.total > shown.length && <p className="muted small">{t('library.artifactsCut', { n: shown.length, total: listed.total })}</p>}
      {page.partial && <p className="muted small">{t('library.artifactsPartial')}</p>}
      {answer?.error != null && <ListState error={answer.error} errorKey="library.artifactsError" loading={false} title="" body="" onRetry={retry} />}
      {shown.length === 0 && waiting && <Skeleton lines={4} />}
      {shown.length === 0 && q && !waiting && !answer?.error && <EmptyState role="status">{t('library.artifactsNoMatch', { q })}</EmptyState>}
      <ul className="library-list" aria-busy={waiting}>
        {shown.map((a) => (
          <li key={a.path} className={`library-item${a.exists ? '' : ' gone'}`}>
            <span className="library-row-top">
              <ProviderMark provider={a.provider} />
              <span className="library-title" title={a.path}>{a.name}</span>
              <span className={`tag tag-${a.action}`}>{t(`library.action.${a.action}` as const)}</span>
              {!a.exists && <span className="tag">{t('library.missing')}</span>}
              <span className="grow" />
              {onUse && a.exists && <UseIn onPick={provider => onUse(provider, a)} />}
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
