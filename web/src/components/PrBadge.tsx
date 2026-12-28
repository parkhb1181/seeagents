import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { GitMerge, GitPullRequest, GitPullRequestClosed, GitPullRequestDraft } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { openWebLink, prUrl, pullRequest } from '../lib/recentPrs';
import type { BoardSession, PullRequestSummary, SessionMeta } from '../types';
import { DISMISS_MENUS } from './Menu';

/** The pull requests of a session, oldest first: those its log names, then those opened from Review. */
export function sessionPrs(s: Pick<BoardSession, 'prs'>, m: SessionMeta = {}): string[] {
  const own = Object.keys(m.prs ?? {}).filter(url => m.prs?.[url]).flatMap(url => prUrl(url) ?? []);
  return own.length ? [...new Set([...(s.prs ?? []), ...own])] : s.prs ?? [];
}

const ICONS = { open: GitPullRequest, draft: GitPullRequestDraft, merged: GitMerge, closed: GitPullRequestClosed };
/** Long enough to pass over a row on the way to another one, short enough to reach the card. */
const OPEN_AFTER = 180;
const CLOSE_AFTER = 250;

/** How many pull requests a session opened; pointing at it (or pressing it) lists them. */
export function PrBadge({ urls }: { /** One address per line, so an unchanged list is the same value. */ urls: string }) {
  const { t } = useT();
  const list = urls.split('\n');
  const button = useRef<HTMLButtonElement>(null);
  const card = useRef<HTMLDivElement>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const [open, setOpen] = useState(false);
  const [found, setFound] = useState<PullRequestSummary[]>();

  const later = (next: boolean) => {
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setOpen(next), next ? OPEN_AFTER : CLOSE_AFTER);
  };
  useEffect(() => () => clearTimeout(timer.current), []);

  useEffect(() => {
    if (!open) return;
    let gone = false;
    api.pullRequests(urls.split('\n')).then(
      r => { if (!gone) setFound(r.pull_requests); },
      () => { if (!gone) setFound(old => old ?? []); },
    );
    const close = () => setOpen(false);
    const outside = (e: Event) => {
      const at = e.target as Node;
      if (!card.current?.contains(at) && !button.current?.contains(at)) close();
    };
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      e.preventDefault();
      e.stopPropagation();
      if (card.current?.contains(document.activeElement)) button.current?.focus({ preventScroll: true });
      close();
    };
    document.addEventListener('pointerdown', outside, true);
    document.addEventListener('keydown', key, true);
    // The row it belongs to moved away; its own list may scroll.
    const moved = (e: Event) => { if (!card.current?.contains(e.target as Node)) close(); };
    document.addEventListener('scroll', moved, true);
    window.addEventListener('resize', close);
    window.addEventListener(DISMISS_MENUS, close);
    return () => {
      gone = true;
      document.removeEventListener('pointerdown', outside, true);
      document.removeEventListener('keydown', key, true);
      document.removeEventListener('scroll', moved, true);
      window.removeEventListener('resize', close);
      window.removeEventListener(DISMISS_MENUS, close);
    };
  }, [open, urls]);

  // Beside the sidebar, level with the row, as far as the window allows.
  useLayoutEffect(() => {
    const node = card.current;
    const at = button.current;
    if (!open || !node || !at) return;
    const row = (at.closest('.row') ?? at).getBoundingClientRect();
    const left = Math.min(row.right + 6, window.innerWidth - node.offsetWidth - 8);
    const top = Math.min(row.top, window.innerHeight - node.offsetHeight - 8);
    Object.assign(node.style, { left: `${Math.max(8, left)}px`, top: `${Math.max(8, top)}px` });
  }, [open, found]);

  const label = t('sidebar.prs', { n: list.length });
  return (
    <>
      <button
        ref={button}
        type="button"
        className="row-prs"
        aria-label={label}
        aria-haspopup="dialog"
        aria-expanded={open}
        onMouseEnter={() => later(true)}
        onMouseLeave={() => later(false)}
        onClick={(e) => {
          clearTimeout(timer.current);
          // A press by keyboard goes on into the list; a click keeps what pointing opened.
          const byKey = e.detail === 0;
          setOpen(was => byKey ? !was : true);
          if (byKey && !open) requestAnimationFrame(() => card.current?.querySelector('a')?.focus());
        }}
      >
        <GitPullRequest size={12} aria-hidden="true" />
        {list.length}
      </button>
      {open && createPortal(
        <div ref={card} className="pr-card" role="dialog" aria-label={label} onMouseEnter={() => later(true)} onMouseLeave={() => later(false)}>
          <ul>
            {list.map((url) => {
              const pr = pullRequest(url);
              if (!pr) return null;
              const info = found?.find(f => f.url === url);
              const Icon = info?.state ? ICONS[info.state] : GitPullRequest;
              const name = `${pr.repo} #${pr.number}`;
              return (
                <li key={url}>
                  <a
                    href={url}
                    target="_blank"
                    rel="noreferrer noopener"
                    title={info?.title}
                    onClick={(e) => { e.preventDefault(); setOpen(false); openWebLink(url, info?.title).catch(() => {}); }}
                  >
                    <span className="pr-title">{info?.title || name}</span>
                    <span className="pr-line">
                      <span className={`pr-state${info?.state ? ` pr-${info.state}` : ''}`}>
                        <Icon size={12} aria-hidden="true" />
                        {info?.state ? t(`git.prState.${info.state}`) : found ? t('sidebar.prUnknown') : '…'}
                      </span>
                      {info?.title && <span className="pr-repo">{pr.repo}</span>}
                      {info?.title && <span>#{pr.number}</span>}
                      {info?.state && (
                        <span className="pr-size">
                          <span className="pr-added">+{info.additions?.toLocaleString()}</span>{' '}
                          <span className="pr-deleted">−{info.deletions?.toLocaleString()}</span>
                        </span>
                      )}
                    </span>
                  </a>
                </li>
              );
            })}
          </ul>
        </div>,
        document.body,
      )}
    </>
  );
}
