import { AlertTriangle } from 'lucide-react';
import { useT } from '../i18n';
import { fmtDate, fmtTime, quotaLevel } from '../lib/format';
import { accountHeadline, currentWindows, isExhausted, percentLeft, poolKey, windowLabel } from '../lib/quota';
import type { PublicAccount, QuotaWindow } from '../types';
import { depletesBeforeReset, resetTexts } from './QuotaDetails';
import { useWindowNames } from './useWindowNames';

const FIVE = /(?:^|\s)(?:session|5h|five[ _-]?hour)(?:\s*\(5h\))?$/i;
const WEEK = /(?:^|\s)(?:weekly|week|7d|seven[ _-]?day)(?:\s*\(7d\))?$/i;

/** An account's limits by column: the 5-hour and weekly ones of the plan (or, without one,
 *  of its best model pool), then every other limit. Nothing is left out. */
export function quotaColumns(windows: QuotaWindow[]): { five: QuotaWindow[]; week: QuotaWindow[]; rest: QuotaWindow[] } {
  const { win } = accountHeadline(windows);
  const pool = windows.some(w => poolKey(w) === '') || !win ? '' : poolKey(win);
  const out = { five: [] as QuotaWindow[], week: [] as QuotaWindow[], rest: [] as QuotaWindow[] };
  for (const w of windows) {
    const own = poolKey(w) === pool;
    if (own && (w.id === 'five_hour' || FIVE.test(w.label.trim()))) out.five.push(w);
    else if (own && (w.id === 'seven_day' || WEEK.test(w.label.trim()))) out.week.push(w);
    else out.rest.push(w);
  }
  return out;
}

function Limit({ w, account, clock, bare }: { w: QuotaWindow; account: PublicAccount; clock: '12h' | '24h'; bare: boolean }) {
  const { t, lang } = useT();
  const names = useWindowNames();
  const pct = percentLeft(w);
  const level = quotaLevel(pct);
  const label = windowLabel(w, names);
  const reset = resetTexts(w.resets_at, t, lang, clock);
  const pace = account.window_paces?.find(p => p.window_id === w.id);
  const text = pct == null ? t('acct.noData') : t('acct.left', { pct: Math.round(pct) });
  // The column says "Weekly"; a model limit still needs its name.
  const model = label.includes(' · ') ? label.split(' · ').slice(1).join(' · ') : label;
  return <div className={`quota-cell quota-detail lv-${level}`}>
    <p className="quota-cell-value">
      <strong>{pct == null ? '—' : `${Math.round(pct)}%`}</strong>
      {!bare && <span>{poolKey(w) && label.includes(' · ') ? model : label}</span>}
    </p>
    <div className="quota-detail-track" role="meter" aria-label={t('acct.meterAria', { label })} aria-valuemin={0} aria-valuemax={100}
      aria-valuenow={pct ?? undefined} aria-valuetext={text}>
      <span style={{ width: `${pct ?? 0}%` }} />
    </div>
    {reset.resetIn != null && <p title={reset.full}>{reset.short}</p>}
    {pace && depletesBeforeReset(pace) && !isExhausted(w) && <p className="quota-cell-warning">
      <AlertTriangle size={12} aria-hidden="true" />
      {t('quota.depletesBeforeReset', { when: `${fmtDate(pace.empty_at, lang)} ${fmtTime(pace.empty_at, lang, clock)}` })}
    </p>}
    {w.extra_note && <p>{w.extra_note}</p>}
  </div>;
}

/** The three limit columns of one account's row; `t('acct.colModels')` and the rest head them. */
export function QuotaCells({ account, clock }: { account: PublicAccount; clock: '12h' | '24h' }) {
  const { t } = useT();
  const columns = quotaColumns(currentWindows(account));
  return <>{([['five', 'acct.five'], ['week', 'acct.week'], ['rest', 'acct.colModels']] as const).map(([key, head]) => (
    <div key={key} className={`acct-cell acct-cell-${key}`} data-label={t(head)}>
      {columns[key].length === 0 && <span className="muted">{t('acct.none')}</span>}
      {columns[key].map(w => <Limit key={w.id} w={w} account={account} clock={clock} bare={key !== 'rest' && poolKey(w) === ''} />)}
    </div>
  ))}</>;
}
