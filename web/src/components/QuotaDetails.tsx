import { AlertTriangle, Clock } from 'lucide-react';
import { useT, type TFn } from '../i18n';
import { accountName, fmtDate, fmtDuration, fmtPercent, fmtRelative, fmtTime, maskEmails, numberFormat, quotaLevel, secondsUntil, type Lang } from '../lib/format';
import { percentLeft, accountHeadline, currentWindows, headlineWindow, isExhausted, windowLabel } from '../lib/quota';
import { useSettings } from '../state/app';
import type { PublicAccount, WindowPace } from '../types';
import { QuotaRing, useWindowNames } from './QuotaRing';
import './quota.css';

export function syncTimeText(account: PublicAccount, t: TFn, lang: Lang) {
  return account.last_synced_at
    ? t('acct.synced', { when: fmtRelative(account.last_synced_at, lang) })
    : t('acct.syncTimeUnknown');
}

export function syncErrorText(error: string, t: TFn, mask: boolean) {
  const app = error.match(/^Local login asleep\. Open or run (.+) once\.$/)?.[1];
  if (app) return t('acct.asleep', { app });
  const code = error.match(/HTTP (401|403)\b/)?.[1];
  return code ? `${t('gpt.unavailable')} (HTTP ${code})` : maskEmails(error, mask);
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

/** The headline of an account: one large ring for the limit that binds first, as % left —
 *  or, for an account made of separate model pools, for the best usable pool. Used-up pools
 *  stay visible as warning chips under the ring. */
export function QuotaHeadline({ account, clock, name }: { account: PublicAccount; clock: '12h' | '24h'; name: string }) {
  const { t, lang } = useT();
  const names = useWindowNames();
  const { win, pooled, exhausted } = accountHeadline(account.windows);
  const pct = percentLeft(win);
  const level = quotaLevel(pct);
  const label = win ? windowLabel(win, names) : t('acct.noData');
  const reset = resetTexts(win?.resets_at ?? null, t, lang, clock);
  const aria = win && pct != null ? t(pooled ? 'quota.poolRingAria' : 'quota.ringAria', { name, label, pct: Math.round(pct) }) : `${name}: ${t('acct.noData')}`;
  return (
    <div className={`quota-headline lv-${level}`} role="group" aria-label={aria}>
      <QuotaRing pct={pct} size={104} stroke={2.8}>
        <b className="quota-ring-pct" aria-hidden="true">{fmtPercent(pct)}</b>
        <span className="quota-ring-word" aria-hidden="true">{t('quota.leftWord')}</span>
      </QuotaRing>
      <span className="quota-headline-label" aria-hidden="true" title={t(pooled ? 'quota.bestPool' : 'quota.tightest')}>{label}</span>
      {win && <span className="quota-headline-reset" title={reset.full}>{reset.short}</span>}
      {exhausted.map((w) => {
        const r = resetTexts(w.resets_at, t, lang, clock);
        return <span key={w.id} className="quota-chip quota-chip-warn" title={r.full}>
          <AlertTriangle size={12} aria-hidden="true" />
          {t('quota.poolExhausted', { label: windowLabel(w, names) })}
        </span>;
      })}
    </div>
  );
}

export function QuotaDetails({ account, clock, pacesOnly = false, compact = false }: { account: PublicAccount; clock: '12h' | '24h'; pacesOnly?: boolean; compact?: boolean }) {
  const { t, lang } = useT();
  const { settings } = useSettings();
  const names = useWindowNames();
  const paces = new Map((account.window_paces ?? []).map((p) => [p.window_id, p]));
  const windows = currentWindows(account).filter((w) => !pacesOnly || paces.has(w.id));
  const headline = headlineWindow(windows);
  const matchedPaces = windows.flatMap(w => {
    const pace = paces.get(w.id);
    return pace ? [{ window: w, pace }] : [];
  });
  const credits = account.extra_credits_balance == null ? null
    : account.provider === 'claude' ? numberFormat(lang, { style: 'currency', currency: 'USD' }).format(account.extra_credits_balance) : numberFormat(lang).format(account.extra_credits_balance);
  const rows = windows.map((w) => {
    const pace = paces.get(w.id);
    const reset = resetTexts(w.resets_at, t, lang, clock);
    const pct = percentLeft(w);
    const level = quotaLevel(pct);
    const remaining = pct ?? 0;
    const label = windowLabel(w, names);
    const remainingText = level === 'unknown' ? t('acct.noData') : t('acct.left', { pct: Math.round(remaining) });
    const meter = <div className="quota-detail-track" role="meter" aria-label={t('acct.meterAria', { label })} aria-valuemin={0} aria-valuemax={100} aria-valuenow={level === 'unknown' ? undefined : remaining} aria-valuetext={remainingText}>
      <span style={{ width: `${level === 'unknown' ? 0 : remaining}%` }} />
    </div>;
    const binding = compact && w === headline;
    return <li key={w.id} className={`quota-detail lv-${level}${binding ? ' quota-binding' : ''}`}>
      {compact ? (
        <div className="quota-window-summary">
          <span className="quota-window-label" title={binding ? t('quota.tightest') : undefined}>{label}</span>
          <div className="quota-window-remaining">
            {meter}<strong>{remainingText}</strong>
          </div>
          <span className="quota-window-reset muted" title={reset.full}>
            {reset.resetIn != null && <Clock size={12} aria-hidden="true" />}
            {reset.short}
          </span>
        </div>
      ) : <>
        <div className="quota-detail-heading">
          <span>{label}</span><strong>{remainingText}</strong>
        </div>
        {meter}
        {reset.resetIn != null && <span className="muted small">{reset.full}</span>}
      </>}
      {compact && pace && depletesBeforeReset(pace) && !isExhausted(w) && <span className="quota-pace-warning">
        <AlertTriangle size={13} aria-hidden="true" />
        {t('quota.depletesBeforeReset', { when: `${fmtDate(pace.empty_at, lang)} ${fmtTime(pace.empty_at, lang, clock)}` })}
      </span>}
      {w.extra_note && <span className="muted small">{w.extra_note}</span>}
      {!compact && pace && <PaceLine pace={pace} clock={clock} />}
    </li>;
  });
  return (
    <div className={`quota-details${compact ? ' quota-details-compact' : ''} prov-tone-${account.provider}`}>
      {pacesOnly && <span className="muted small">{syncTimeText(account, t, lang)}</span>}
      {!compact && !pacesOnly && credits != null && <p>
        {t('quota.credits')}: <strong>{credits}</strong>
      </p>}
      {compact ? (
        <div className="quota-overview">
          <QuotaHeadline account={{ ...account, windows }} clock={clock} name={maskEmails(accountName(account), settings.privacy.mask)} />
          {windows.length ? <ul className="quota-bars" aria-label={t('quota.byWindow')}>{rows}</ul> : <span className="muted small">{t('acct.noData')}</span>}
        </div>
      ) : <ul className="quota-bars">{rows}</ul>}
      {compact && credits != null && <p className="quota-chips"><span className="quota-chip">{t('quota.credits')} {credits}</span></p>}
      {compact && matchedPaces.length > 0 && <details className="quota-pace-disclosure">
        <summary>{t('quota.paces')}</summary>
        <div className="quota-pace-list">
          {matchedPaces.map(({ window: w, pace }) => <div key={w.id}>
            <h4>{windowLabel(w, names)}</h4>
            <PaceLine pace={pace} clock={clock} />
          </div>)}
        </div>
      </details>}
    </div>
  );
}
