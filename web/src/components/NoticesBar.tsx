import { useEffect, useRef, useState } from 'react';
import { api } from '../api';
import { useT } from '../i18n';
import { phoneStorageKey } from '../lib/phone';
import type { Notice, NoticesPage, PaneRef } from '../types';
import { ChevronDown } from 'lucide-react';
import { StatusDot } from './ui';
import { dateFormat } from '../lib/format';

/** Fired when a notice arrives over the encrypted channel. */
export const NOTICES = 'seeagents:notices';
const SEEN = 'seeagents.noticesSeen';
const seenKey = () => phoneStorageKey(SEEN);

/** A restarted desktop numbers notices from zero again. */
export async function unreadNotices(seen: number, load = api.getNotices) {
  const page = await load(seen);
  return page.last < seen ? { reset: true, page: await load(0) } : { reset: false, page };
}

/** Fetch the initial notice section alongside the board before its first paint. */
export async function initialPhoneNotices(): Promise<NoticesPage> {
  const seen = Number(localStorage.getItem(seenKey()) ?? '0') || 0;
  // NoticesBar still owns the persisted seen cursor and refreshes on mount.
  return (await unreadNotices(seen)).page;
}

/** Missed notifications on the phone: what happened since the user last looked. */
export function NoticesBar({ onOpen, initial }: { onOpen: (ref: PaneRef) => void; initial?: NoticesPage }) {
  const { t, lang } = useT();
  const [list, setList] = useState<Notice[]>(() => initial?.notices.slice(-10).reverse() ?? []);
  const [last, setLast] = useState(initial?.last ?? 0);
  const [open, setOpen] = useState(false);
  const requestId = useRef(0);
  useEffect(() => {
    let pending = false;
    let again = false;
    let stopped = false;
    let lastLoaded = 0;
    let controller: AbortController | undefined;
    const load = () => {
      if (stopped || document.hidden) return;
      if (pending) { again = true; return; }
      pending = true;
      controller = new AbortController();
      const current = controller;
      const signal = current.signal;
      const deadline = setTimeout(() => current.abort(), 15_000);
      const request = ++requestId.current;
      const seen = Number(localStorage.getItem(seenKey()) ?? '0') || 0;
      unreadNotices(seen, cursor => api.getNotices(cursor, signal)).then(({ page, reset }) => {
        if (request !== requestId.current || signal.aborted) return;
        lastLoaded = Date.now();
        if (reset) localStorage.setItem(seenKey(), '0');
        setList(page.notices.slice(-10).reverse());
        setLast(page.last);
      }, () => {}).finally(() => {
        clearTimeout(deadline);
        pending = false;
        if (again) { again = false; load(); }
      });
    };
    // One startup read; a ready event during that read need not fetch it again.
    const ready = () => { if (!pending && Date.now() - lastLoaded > 1500) load(); };
    const onVisibility = () => {
      if (document.hidden) { again = false; controller?.abort(); }
      else if (!pending) ready();
      else again = true;
    };
    load();
    document.addEventListener('visibilitychange', onVisibility);
    window.addEventListener(NOTICES, load);
    window.addEventListener('seeagents:phone-live-ready', ready);
    return () => {
      stopped = true;
      controller?.abort();
      requestId.current++;
      document.removeEventListener('visibilitychange', onVisibility);
      window.removeEventListener(NOTICES, load);
      window.removeEventListener('seeagents:phone-live-ready', ready);
    };
  }, []);
  if (list.length === 0) return null;
  const fmt = dateFormat(lang, { hour: '2-digit', minute: '2-digit' });
  const clear = () => {
    requestId.current++;
    localStorage.setItem(seenKey(), String(last));
    setList([]);
  };
  const shape = (k: string) => (k === 'failed' ? 'failed' : k === 'done' ? 'done' : 'needs');
  const fold = (
    <button type="button" className="notices-fold" aria-expanded={open} aria-label={t('notices.toggle', { n: list.length })} onClick={() => setOpen((v) => !v)}>
      <span aria-hidden="true">{t('notices.title')}</span>
      <span className="notice-shapes" aria-hidden="true">
        {list.map((n) => (
          <StatusDot key={n.seq} status={shape(n.kind)} size={8} />
        ))}
      </span>
      <ChevronDown className="chev" size={14} aria-hidden="true" />
    </button>
  );
  if (!open) return fold;
  return (
    <>
      {fold}
      <section className="notices" aria-label={t('notices.title')}>
      <header className="notices-head">
        <span className="grow" />
        <button type="button" className="link-btn small" onClick={clear}>
          {t('notices.clear')}
        </button>
      </header>
      <ul className="library-list">
        {list.map((n) => {
          const at = n.key ? n.key.indexOf(':') : -1;
          const ref = n.key && at > 0 ? { provider: n.key.slice(0, at), id: n.key.slice(at + 1) } : null;
          return (
            <li key={n.seq}>
              <button
                type="button"
                className={`library-row notice notice-${n.kind}`}
                disabled={!ref || !['claude', 'codex', 'antigravity'].includes(ref.provider)}
                onClick={() => ref && onOpen(ref as PaneRef)}
              >
                <span className="library-row-top">
                  <span className={`tag tag-${n.kind}`}>{t(`notices.kind.${n.kind}` as const)}</span>
                  <span className="library-title">{n.title || n.project || 'SeeAgents'}</span>
                  <span className="grow" />
                  <span className="muted small">{fmt.format(new Date(n.at))}</span>
                </span>
                {n.project && <span className="muted small">{n.project}</span>}
              </button>
            </li>
          );
        })}
      </ul>
      </section>
    </>
  );
}
