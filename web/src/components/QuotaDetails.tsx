import { useT, type TFn } from '../i18n';
import { fmtDate, fmtDuration, fmtRelative, fmtTime, maskEmails, numberFormat, quotaLevel, secondsUntil, type Lang } from '../lib/format';
import { percentLeft, currentWindows, windowLabel } from '../lib/quota';
import type { PublicAccount, WindowPace } from '../types';
import { useWindowNames } from './useWindowNames';
import './quota.css';

export function syncTimeText(account: PublicAccount, t: TFn, lang: Lang) {
  return account.last_synced_at
    ? t('acct.synced', { when: fmtRelative(account.last_synced_at, lang) })
    : t('acct.syncTimeUnknown');
}

export function syncErrorText(error: string, t: TFn, mask: boolean) {
  const app = error.match(/^Local login asleep\. Open or run (.+) once\.$/)?.[1]
    ?? error.match(/ login expired\. Run (.+) with this account once\b/)?.[1];
  if (app) return t('acct.asleep', { app });
  const code = error.match(/HTTP (401|403)\b/)?.[1];
  if (code) return `${t('gpt.unavailable')} (HTTP ${code})`;
  // "No refresh token: sign in again"
  return /\bsign in again\b/i.test(error) ? t('acct.signInAgain') : maskEmails(error, mask);
}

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

/** When a limit resets: a short form for rows ("in 2d 4h") and the full sentence for tooltips. */
export function resetTexts(iso: string | null, t: TFn, lang: Lang, clock: '12h' | '24h') {
  const resetIn = secondsUntil(iso);
  const resetAt = `${fmtDate(iso, lang)} ${fmtTime(iso, lang, clock)}`;
  const full = resetIn == null ? t('acct.noReset') : resetIn > 0 ? t('acct.resetIn', { time: fmtDuration(resetIn, lang), when: resetAt }) : t('acct.resetSoon');
  const short = resetIn != null && resetIn > 0 ? t('quota.resetInShort', { time: fmtDuration(resetIn, lang) }) : full;
  return { resetIn, full, short };
}

/** How fast each limit of an account is used up, for the details of its row. */
export function QuotaPaces({ account, clock }: { account: PublicAccount; clock: '12h' | '24h' }) {
  const { t, lang } = useT();
  const names = useWindowNames();
  const paces = new Map((account.window_paces ?? []).map((p) => [p.window_id, p]));
  return (
    <div className="quota-details">
      <span className="muted small">{syncTimeText(account, t, lang)}</span>
      <ul className="quota-bars">{currentWindows(account).flatMap((w) => {
        const pace = paces.get(w.id);
        if (!pace) return [];
        const pct = percentLeft(w);
        const level = quotaLevel(pct);
        const label = windowLabel(w, names);
        const left = pct == null ? t('acct.noData') : t('acct.left', { pct: Math.round(pct) });
        const reset = resetTexts(w.resets_at, t, lang, clock);
        return [<li key={w.id} className={`quota-detail lv-${level}`}>
          <div className="quota-detail-heading"><span>{label}</span><strong>{left}</strong></div>
          <div className="quota-detail-track" role="meter" aria-label={t('acct.meterAria', { label })} aria-valuemin={0} aria-valuemax={100} aria-valuenow={pct ?? undefined} aria-valuetext={left}>
            <span style={{ width: `${pct ?? 0}%` }} />
          </div>
          {reset.resetIn != null && <span className="muted small">{reset.full}</span>}
          {w.extra_note && <span className="muted small">{w.extra_note}</span>}
          <PaceLine pace={pace} clock={clock} />
        </li>];
      })}</ul>
    </div>
  );
}
