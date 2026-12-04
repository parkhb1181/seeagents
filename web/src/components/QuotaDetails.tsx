import { AlertTriangle, Clock } from 'lucide-react';
import { useT } from '../i18n';
import { fmtDate, fmtDuration, fmtRelative, fmtTime, numberFormat, quotaLevel, secondsUntil } from '../lib/format';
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

/** A warning is meaningful only when the forecast is strictly before the reset. */
export function depletesBeforeReset(pace: WindowPace): boolean {
  return !!pace.empty_at && Date.parse(pace.empty_at) < Date.parse(pace.resets_at);
}

export function PaceLine({ pace, clock }: { pace: WindowPace; clock: '12h' | '24h' }) {
  const { t, lang } = useT();
  const points = pacePoints(pace);
  const rate = pace.pct_per_hour == null ? null : numberFormat(lang, { maximumFractionDigits: 2 }).format(pace.pct_per_hour);
  return (
    <div className="quota-pace">
      <div className="quota-pace-copy">
        <strong>{rate === null ? t('acct.noData') : t('quota.rate', { rate })}</strong>
        {rate !== null && <span className="muted">{t(pace.basis === 'recent' ? 'quota.recent' : 'quota.average')}</span>}
        {depletesBeforeReset(pace)
          ? <span>{t('quota.eta', { when: `${fmtDate(pace.empty_at, lang)} ${fmtTime(pace.empty_at, lang, clock)}` })}</span>
          : rate !== null && pace.remaining_percent > 0.5 && <span>{t('quota.noEta')}</span>}
      </div>
      {points.length > 0 ? (
        <figure className="quota-pace-figure" aria-label={t('quota.chart')}>
          <figcaption className="muted">{t('quota.chartUsed')}</figcaption>
          <div className="quota-pace-plot">
            <div className="quota-pace-y muted" aria-hidden="true"><span>100%</span><span>0%</span></div>
            <svg viewBox="0 0 100 100" preserveAspectRatio="none" className="quota-pace-chart" aria-hidden="true">
              <g transform="translate(0 100) scale(1 -1)">
                <path className="quota-pace-guide" d="M0 0 L100 100" fill="none" vectorEffect="non-scaling-stroke" />
                {points.length > 1 && <polyline points={points.map((p) => p.join(',')).join(' ')} fill="none" stroke="currentColor" strokeWidth="1.5" vectorEffect="non-scaling-stroke" />}
                {points.length === 1 && <line x1={points[0][0]} y1={points[0][1]} x2={points[0][0]} y2={points[0][1]} stroke="currentColor" strokeWidth="4" strokeLinecap="round" vectorEffect="non-scaling-stroke" />}
              </g>
            </svg>
            <div className="quota-pace-x muted"><span>{t('quota.windowStart')}</span><span>{t('quota.windowReset')}</span></div>
          </div>
          <div className="quota-pace-legend muted">
            <span><i aria-hidden="true" />{t('quota.actualUsage')}</span>
            <span><i className="quota-pace-legend-guide" aria-hidden="true" />{t('quota.uniformUsage')}</span>
          </div>
        </figure>
      ) : <span className="muted small">{t('quota.noReadings')}</span>}
    </div>
  );
}

export function QuotaDetails({ account, clock, pacesOnly = false, compact = false }: { account: PublicAccount; clock: '12h' | '24h'; pacesOnly?: boolean; compact?: boolean }) {
  const { t, lang } = useT();
  const paces = new Map((account.window_paces ?? []).map((p) => [p.window_id, p]));
  const windows = account.windows.filter((w) => !pacesOnly || paces.has(w.id));
  const matchedPaces = windows.flatMap(w => {
    const pace = paces.get(w.id);
    return pace ? [{ window: w, pace }] : [];
  });
  return (
    <div className={`quota-details${compact ? ' quota-details-compact' : ''}`}>
      {pacesOnly && <span className="muted small">{t("acct.synced", { when: fmtRelative(account.last_synced_at, lang) })}</span>}
      {!compact && !pacesOnly && account.extra_credits_balance != null && <p>
        {t('quota.credits')}: <strong>{account.provider === 'claude' ? numberFormat(lang, { style: 'currency', currency: 'USD' }).format(account.extra_credits_balance) : numberFormat(lang).format(account.extra_credits_balance)}</strong>
      </p>}
      {compact && !windows.length && <span className="muted small">{t('acct.noData')}</span>}
      {windows.map((w) => {
        const pace = paces.get(w.id);
        const resetIn = secondsUntil(w.resets_at);
        const resetAt = `${fmtDate(w.resets_at, lang)} ${fmtTime(w.resets_at, lang, clock)}`;
        const resetFull = resetIn == null ? t('acct.noReset') : resetIn > 0 ? t('acct.resetIn', { time: fmtDuration(resetIn, lang), when: resetAt }) : t('acct.resetSoon');
        const level = quotaLevel(w.remaining_percent);
        const remaining = Math.max(0, Math.min(100, w.remaining_percent ?? 0));
        const remainingText = level === 'unknown' ? t('acct.noData') : t('acct.left', { pct: Math.round(remaining) });
        const meter = <div className="quota-detail-track" role="meter" aria-label={t('acct.meterAria', { label: w.label })} aria-valuemin={0} aria-valuemax={100} aria-valuenow={level === 'unknown' ? undefined : remaining} aria-valuetext={remainingText}>
          <span style={{ width: `${level === 'unknown' ? 0 : remaining}%` }} />
        </div>;
        return <div key={w.id} className={`quota-detail lv-${level}`}>
          {compact ? (
            <div className="quota-window-summary">
              <span className="quota-window-label">{w.label}</span>
              <div className="quota-window-remaining">
                {meter}<strong>{remainingText}</strong>
              </div>
              <span className="quota-window-reset muted" title={resetFull}>
                <Clock size={12} aria-hidden="true" />
                {resetIn != null && resetIn > 0 ? t('quota.resetInShort', { time: fmtDuration(resetIn, lang) }) : resetFull}
              </span>
            </div>
          ) : <>
            <div className="quota-detail-heading">
              <span>{w.label}</span><strong>{remainingText}</strong>
            </div>
            {meter}
            {resetIn != null && <span className="muted small">{resetFull}</span>}
          </>}
          {compact && pace && depletesBeforeReset(pace) && <span className="quota-pace-warning">
            <AlertTriangle size={13} aria-hidden="true" />
            {t('quota.depletesBeforeReset', { when: `${fmtDate(pace.empty_at, lang)} ${fmtTime(pace.empty_at, lang, clock)}` })}
          </span>}
          {w.extra_note && <span className="muted small">{w.extra_note}</span>}
          {!compact && pace && <PaceLine pace={pace} clock={clock} />}
        </div>;
      })}
      {compact && matchedPaces.length > 0 && <details className="quota-pace-disclosure">
        <summary>{t('quota.paces')}</summary>
        <div className="quota-pace-list">
          {matchedPaces.map(({ window: w, pace }) => <div key={w.id}>
            <h4>{w.label}</h4>
            <PaceLine pace={pace} clock={clock} />
          </div>)}
        </div>
      </details>}
    </div>
  );
}
