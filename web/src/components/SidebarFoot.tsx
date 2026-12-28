import type { ReactNode } from 'react';
import { AlertTriangle, Gauge, Settings as Gear, Zap } from 'lucide-react';
import { useT } from '../i18n';
import { dateFormat, fmtTime, maskEmails, quotaLevel, displayAccounts, quotaEligible, topRecommendation, secondsUntil, type Lang } from '../lib/format';
import { percentLeft, accountHeadline, currentWindows, headlineWindow, windowLabel } from '../lib/quota';
import { syncErrorText, syncTimeText } from './QuotaDetails';
import { useWindowNames } from './useWindowNames';
import { useDashboard, useSettings } from '../state/app';
import type { PublicAccount } from '../types';
import { ProviderMark } from './ui';
import { UpdateButton } from './UpdateButton';

/** Short reset time for the sidebar: the clock time within 20 hours, else a numeric date. */
function footReset(iso: string | null | undefined, lang: Lang, clock: '24h' | '12h'): string {
  const left = secondsUntil(iso);
  if (left === null) return '';
  if (left <= 20 * 3600) return fmtTime(iso, lang, clock);
  return dateFormat(lang, { month: 'numeric', day: 'numeric' }).format(new Date(iso as string));
}

/** Short row name: the service is the mark, so the plan (or the account's own name) is enough;
 *  the label tells two accounts with the same service and plan apart. */
function footName(a: PublicAccount, all: PublicAccount[]): string {
  const base = a.plan?.trim() || a.label?.trim() || a.provider_name;
  const twins = all.filter((x) => x.enabled && x.provider === a.provider && (x.plan?.trim() || x.label?.trim() || x.provider_name) === base);
  return twins.length > 1 && a.label?.trim() ? a.label.trim() : base;
}

/** Bottom of the sidebar: per account its plan-wide limit (% left, and when it resets), then the default agent, account and settings controls. */
export function SidebarFoot({ compact, accountsOpen, agents, action }: { compact: boolean; accountsOpen: boolean; agents?: ReactNode;
  /** The phone's main button: with it, the limits stay one tap away instead of taking the space. */
  action?: ReactNode }) {
  const { t, lang } = useT();
  const dashboard = useDashboard();
  const { settings } = useSettings();
  const data = dashboard.data;
  const ranked = data ? displayAccounts(data.accounts, data.recommendations) : [];
  const accounts = ranked.slice(0, 3);
  const more = ranked.length - accounts.length;
  const top = data && topRecommendation(ranked, data.recommendations)?.account_id;
  const names = useWindowNames();
  // The lowest headline limit colours the rail's gauge when it runs low.
  const lowest = ranked
    .filter(quotaEligible)
    .map((a) => percentLeft(headlineWindow(currentWindows(a))))
    .filter((v): v is number => typeof v === 'number')
    .sort((x, y) => x - y)[0];
  const railLevel = quotaLevel(lowest);
  if (compact) {
    return (
      <div className="rail-foot">
        <UpdateButton compact />
        {agents}
        <a href="#/accounts" aria-current={accountsOpen ? 'page' : undefined} className={`icon-btn rail-gauge lv-${railLevel}`} aria-label={t('nav.accounts')} title={t('nav.accounts')}>
          <Gauge size={16} aria-hidden="true" />
        </a>
        <a href="#/settings" className="icon-btn" aria-label={t('nav.settings')} title={t('nav.settings')}>
          <Gear size={16} aria-hidden="true" />
        </a>
      </div>
    );
  }
  return (
    <footer className="sidebar-foot">
      {!action && accounts.length > 0 && (
        <ul className="foot-quota" aria-label={t('nav.accounts')}>
          {accounts.map((a) => {
            const { win, pooled, exhausted } = accountHeadline(currentWindows(a));
            const pct = percentLeft(win);
            const level = quotaLevel(pct);
            const name = footName(a, data?.accounts ?? []);
            const reset = footReset(win?.resets_at, lang, settings.clock);
            const windowName = win ? windowLabel(win, names) : t('acct.noData');
            const tip = [
              maskEmails(`${a.provider_name} · ${a.label || name}${a.email ? ` (${a.email})` : ''}`, settings.privacy.mask),
              a.last_error && `${t('usage.syncFailed')} · ${syncTimeText(a, t, lang)} · ${syncErrorText(a.last_error, t, settings.privacy.mask)}`,
              `${t(pooled ? 'quota.bestPool' : 'quota.tightest')}: ${windowName} ${pct == null ? '' : t('acct.left', { pct: Math.round(pct) })}`.trim(),
              reset && t('quota.resetsAt', { when: reset }),
              ...exhausted.map((w) => t('quota.poolExhausted', { label: windowLabel(w, names) })),
            ]
              .filter(Boolean)
              .join(' · ');
            return (
              <li key={a.id} className={`lv-${level} prov-tone-${a.provider}${a.id === top ? ' foot-top' : ''}`} title={tip}>
                <span className="foot-who" aria-hidden="true">
                  <span className="foot-name">
                    <ProviderMark provider={a.provider} size={11} />
                    {a.id === top && <Zap size={10} aria-hidden="true" className="foot-zap" />}
                    <span>{maskEmails(name, settings.privacy.mask)}</span>
                    {(a.last_error || exhausted.length > 0) && <AlertTriangle size={10} aria-hidden="true" className="foot-warn" />}
                  </span>
                  <span className="foot-limit">
                    {[windowName, reset].filter(Boolean).join(' · ')}
                  </span>
                </span>
                <b aria-hidden="true">{pct == null ? '—' : t('acct.left', { pct: Math.round(pct) })}</b>
                <span className="sr-only">{tip}</span>
              </li>
            );
          })}
        </ul>
      )}
      <UpdateButton />
      <div className="foot-row">
        {agents}
        <a href="#/accounts" aria-current={accountsOpen ? 'page' : undefined} className="foot-link" title={t('nav.accounts')}>
          <Gauge size={15} aria-hidden="true" />
          <span>{t('nav.accounts')}</span>
          {!action && more > 0 && <span className="foot-more">{t('sidebar.moreAccounts', { n: more })}</span>}
        </a>
        <a href="#/settings" className="icon-btn" aria-label={t('nav.settings')} title={t('nav.settings')}>
          <Gear size={16} aria-hidden="true" />
        </a>
        {action}
      </div>
    </footer>
  );
}
