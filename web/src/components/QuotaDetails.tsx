import { useT } from '../i18n';
import { fmtDate, fmtDuration, fmtPercent, fmtRelative, fmtTime, numberFormat, quotaLevel, secondsUntil } from '../lib/format';
import type { PublicAccount, WindowPace } from '../types';
import './quota.css';

/** Plot real readings against a uniform-use guideline, not fabricated history. */
export function pacePoints(p: WindowPace) {
  const start = Date.parse(p.started_at);
  const span = Math.max(1, Date.parse(p.resets_at) - start);
  return p.samples.map((s) => {
    const x = Math.max(0, Math.min(100, (Date.parse(s.at) - start) / span * 100));
    const y = Math.max(0, Math.min(100, 100 - s.remaining));
    return [x, y] as const;
  });
}

export function PaceLine({ pace, clock }: { pace: WindowPace; clock: '12h' | '24h' }) {
  const { t, lang } = useT();
  const points = pacePoints(pace);
  const rate = pace.pct_per_hour == null ? '—' : numberFormat(lang, { maximumFractionDigits: 2 }).format(pace.pct_per_hour);
  return (
    <div className="quota-pace">
      <div className="quota-pace-copy">
        <span>{t('quota.rate', { rate })} · {t(pace.basis === 'recent' ? 'quota.recent' : 'quota.average')}</span>
        <span>{pace.empty_at ? t('quota.eta', { when: `${fmtDate(pace.empty_at, lang)} ${fmtTime(pace.empty_at, lang, clock)}` }) : pace.pct_per_hour !== null && pace.remaining_percent > 0.5 ? t('quota.noEta') : '—'}</span>
      </div>
      <svg viewBox="0 0 100 100" preserveAspectRatio="none" className="quota-pace-chart" role="img" aria-label={t('quota.chart')}>
        <path d="M0 0 L100 100" stroke="currentColor" strokeOpacity=".35" strokeDasharray="3 4" fill="none" vectorEffect="non-scaling-stroke" />
        {points.length > 1 && <polyline points={points.map((p) => p.join(',')).join(' ')} fill="none" stroke="currentColor" strokeWidth="1.5" vectorEffect="non-scaling-stroke" />}
        {points.length === 1 && <circle cx={points[0][0]} cy={points[0][1]} r="3" fill="currentColor" />}
      </svg>
    </div>
  );
}

export function QuotaDetails({ account, clock, pacesOnly = false }: { account: PublicAccount; clock: '12h' | '24h'; pacesOnly?: boolean }) {
  const { t, lang } = useT();
  const paces = new Map((account.window_paces ?? []).map((p) => [p.window_id, p]));
  const windows = account.windows.filter((w) => !pacesOnly || paces.has(w.id));
  return (
    <div className="quota-details">
      {pacesOnly && <span className="muted small">{t("acct.synced", { when: fmtRelative(account.last_synced_at, lang) })}</span>}
      {!pacesOnly && account.extra_credits_balance != null && <p>
        {t('quota.credits')}: <strong>{account.provider === 'claude' ? numberFormat(lang, { style: 'currency', currency: 'USD' }).format(account.extra_credits_balance) : numberFormat(lang).format(account.extra_credits_balance)}</strong>
      </p>}
      {windows.map((w) => {
        const pace = paces.get(w.id);
        const resetIn = secondsUntil(w.resets_at);
        const resetAt = `${fmtDate(w.resets_at, lang)} ${fmtTime(w.resets_at, lang, clock)}`;
        return <div key={w.id} className="quota-detail">
          <div className="quota-detail-heading">
            <span>{w.label}</span><strong className={`lv-${quotaLevel(w.remaining_percent)}`}>{fmtPercent(w.remaining_percent)}</strong>
          </div>
          <div className="quota-detail-track" role="meter" aria-label={w.label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={w.remaining_percent ?? undefined}>
            <span style={{ width: `${Math.max(0, Math.min(100, w.remaining_percent ?? 0))}%` }} />
          </div>
          {resetIn != null && <span className="muted small">{resetIn > 0 ? t('acct.resetIn', { time: fmtDuration(resetIn, lang), when: resetAt }) : t('acct.resetSoon')}</span>}
          {w.extra_note && <span className="muted small">{w.extra_note}</span>}
          {pace && <PaceLine pace={pace} clock={clock} />}
        </div>;
      })}
    </div>
  );
}
