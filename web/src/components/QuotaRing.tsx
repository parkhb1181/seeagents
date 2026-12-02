import { AnchoredPopover, ProgressRing, EmptyState } from './common';
import { memo, useMemo, useState } from 'react';
import { ArrowRight, Clock } from 'lucide-react';
import { useT } from '../i18n';
import { dateFormat, fmtPercent, fmtTime, headlineWindow, pickWindows, quotaLevel } from '../lib/format';
import { useSettings } from '../state/app';
import type { QuotaWindow } from '../types';
import type { PaneAccount } from './Pane';

/** How much of the 5-hour limit is left, as a small ring; click for the details. */
export const QuotaRing = memo(function QuotaRing({ account }: { account: PaneAccount }) {
  const { t, lang } = useT();
  const { settings } = useSettings();
  const [open, setOpen] = useState(false);
  const left = account.five;
  const level = quotaLevel(left);
  const { five, week } = useMemo(() => pickWindows(account.windows ?? []), [account.windows]);
  // Plans without a 5-hour limit (Codex above $100) ring their weekly figure.
  const ringWindow = headlineWindow(account.windows ?? []).weekly ? t('acct.week') : t('acct.five');

  const share = Math.max(0, Math.min(100, left ?? 0)) / 100;

  const reset = (w: QuotaWindow) => {
    if (!w.resets_at) return null;
    const d = new Date(w.resets_at);
    const sameDay = d.toDateString() === new Date().toDateString();
    const day = sameDay ? '' : `${dateFormat(lang, { weekday: 'short' }).format(d)} `;
    const when = `${day}${fmtTime(w.resets_at, lang, settings.clock)}`;
    return (
      <span className="qr-reset" title={t('quota.resetsAt', { when })}>
        <Clock size={12} aria-hidden="true" />
        <span aria-hidden="true">{when}</span>
        <span className="sr-only">{t('quota.resetsAt', { when })}</span>
      </span>
    );
  };
  const row = (label: string, aria: string, w: QuotaWindow | null) => {
    if (!w) return null;
    const pct = w.remaining_percent;
    return (
      <div className="qr-row">
        <div className="qr-line">
          <span title={aria}>{label}</span>
          <span className="qr-meta">
            {reset(w)}
            <b className={`lv-${quotaLevel(pct)}`}>
              {fmtPercent(pct)}
              <span className="sr-only"> {t('acct.left', { pct: Math.round(pct ?? 0) })}</span>
            </b>
          </span>
        </div>
        <div className={`qr-bar lv-${quotaLevel(pct)}`}>
          <span style={{ width: `${Math.max(0, Math.min(100, pct ?? 0))}%` }} />
        </div>
      </div>
    );
  };

  return (
    <AnchoredPopover className="quota-ring-wrap" open={open} onClose={() => setOpen(false)}>
      <button
        type="button"
        className={`quota-ring lv-${level}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={t('quota.ringLabel', { name: account.name, label: ringWindow, pct: fmtPercent(left) })}
        data-tip={`${account.name} · ${fmtPercent(left)}`}
        onClick={() => setOpen((v) => !v)}
      >
        <ProgressRing size={16} share={share} />
      </button>
      {open && (
        <div className="quota-card" role="dialog" tabIndex={-1} aria-label={account.name}>
          <div className="qr-head">
            <span className="qr-name">
              {account.name}
              {account.plan && !account.name.includes(account.plan) ? <span className="muted"> · {account.plan}</span> : null}
            </span>
            <a href="#/accounts" onClick={() => setOpen(false)} title={t('nav.accounts')}>
              {t('quota.all')} <ArrowRight size={13} aria-hidden="true" />
            </a>
          </div>
          {(five || !week) && row(t('acct.fiveShort'), t('acct.five'), five)}
          {row(t('acct.weekShort'), t('acct.week'), week)}
          {!five && !week && <EmptyState>{t('acct.noData')}</EmptyState>}
        </div>
      )}
    </AnchoredPopover>
  );
});
