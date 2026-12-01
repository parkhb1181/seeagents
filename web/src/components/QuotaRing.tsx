import { useEffect, useRef, useState } from 'react';
import { ArrowRight } from 'lucide-react';
import { useT } from '../i18n';
import { dateFormat, fmtPercent, fmtTime, pickWindows, quotaLevel } from '../lib/format';
import { useSettings } from '../state/app';
import type { QuotaWindow } from '../types';
import type { PaneAccount } from './Pane';

/** How much of the 5-hour limit is left, as a small ring; click for the details. */
export function QuotaRing({ account }: { account: PaneAccount }) {
  const { t, lang } = useT();
  const { settings } = useSettings();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const left = account.five;
  const level = quotaLevel(left);
  const { five, week } = pickWindows(account.windows ?? []);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('mousedown', onDown, true);
    document.addEventListener('keydown', onKey, true);
    return () => {
      document.removeEventListener('mousedown', onDown, true);
      document.removeEventListener('keydown', onKey, true);
    };
  }, [open]);

  const r = 5.2;
  const c = 2 * Math.PI * r;
  const share = Math.max(0, Math.min(100, left ?? 0)) / 100;

  const reset = (w: QuotaWindow) => {
    if (!w.resets_at) return '';
    const d = new Date(w.resets_at);
    const sameDay = d.toDateString() === new Date().toDateString();
    const day = sameDay ? '' : `${dateFormat(lang, { weekday: 'short' }).format(d)} `;
    return t('quota.resetsAt', { when: `${day}${fmtTime(w.resets_at, lang, settings.clock)}` });
  };
  const row = (label: string, w: QuotaWindow | null) => {
    if (!w) return null;
    const pct = w.remaining_percent;
    return (
      <div className="qr-row">
        <div className="qr-line">
          <span>{label}</span>
          <span className="muted">
            {reset(w)} <b className={`lv-${quotaLevel(pct)}`}>{t('quota.left', { pct: fmtPercent(pct) })}</b>
          </span>
        </div>
        <div className={`qr-bar lv-${quotaLevel(pct)}`}>
          <span style={{ width: `${Math.max(0, Math.min(100, pct ?? 0))}%` }} />
        </div>
      </div>
    );
  };

  return (
    <div className="quota-ring-wrap" ref={ref}>
      <button
        type="button"
        className={`quota-ring lv-${level}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={t('quota.ringLabel', { name: account.name, pct: fmtPercent(left) })}
        data-tip={`${account.name} · ${t('quota.left', { pct: fmtPercent(left) })}`}
        onClick={() => setOpen((v) => !v)}
      >
        <svg width="16" height="16" viewBox="0 0 14 14" aria-hidden="true">
          <circle cx="7" cy="7" r={r} fill="none" stroke="currentColor" strokeOpacity="0.2" strokeWidth="2" />
          <circle
            cx="7"
            cy="7"
            r={r}
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeDasharray={`${c * share} ${c}`}
            transform="rotate(-90 7 7)"
          />
        </svg>
      </button>
      {open && (
        <div className="quota-card" role="dialog" aria-label={t('quota.title')}>
          <div className="qr-head">
            <span className="muted">
              {t('quota.title')}
              {account.plan ? ` · ${account.plan}` : ''}
            </span>
            <a href="#/accounts" onClick={() => setOpen(false)}>
              {t('quota.all')} <ArrowRight size={13} aria-hidden="true" />
            </a>
          </div>
          <div className="qr-name">{account.name}</div>
          {(five || !week) && row(t('quota.five'), five)}
          {row(t('quota.week'), week)}
          {!five && !week && <p className="muted small">{t('acct.noData')}</p>}
        </div>
      )}
    </div>
  );
}
