import { IconButton } from './common';
import type { ReactNode } from 'react';
import { BarChart3, Gauge, Settings as Gear, Zap } from 'lucide-react';
import { useT } from '../i18n';
import { dateFormat, fmtPercent, fmtTime, maskEmails, quotaLevel, rankedAccounts, headlineWindow, secondsUntil, type Lang } from '../lib/format';
import { useDashboard, useSettings } from '../state/app';
import { phoneMode } from '../lib/phone';
import type { PublicAccount } from '../types';
import { ProviderMark } from './ui';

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

/** Bottom of the sidebar: the headline limit per account, then the agent, account, usage and settings controls. */
export function SidebarFoot({ compact, usageOn, onUsage, agents }: { compact: boolean; usageOn: boolean; onUsage: () => void; agents?: ReactNode }) {
  const { t, lang } = useT();
  const dashboard = useDashboard();
  const { settings } = useSettings();
  const data = dashboard.data;
  const ranked = data ? rankedAccounts(data.accounts, data.recommendations) : [];
  const accounts = ranked.slice(0, 3);
  const more = ranked.length - accounts.length;
  const top = data?.recommendations[0]?.account_id;
  // The lowest headline limit colours the rail's gauge when it runs low.
  const lowest = ranked
    .map((a) => headlineWindow(a.windows).win?.remaining_percent)
    .filter((v): v is number => typeof v === 'number')
    .sort((x, y) => x - y)[0];
  const railLevel = quotaLevel(lowest);
  // The usage page lives here (not in the top menu): it belongs with the limits.
  const usage = (
    <IconButton
      className={usageOn ? 'on' : undefined}
      label={t('usage.title')}
      aria-pressed={usageOn}
      onClick={onUsage}
    >
      <BarChart3 size={16} aria-hidden="true" />
    </IconButton>
  );
  if (compact) {
    return (
      <div className="rail-foot">
        {agents}
        <a href="#/accounts" className={`icon-btn rail-gauge lv-${railLevel}`} aria-label={t('nav.accounts')} title={t('nav.accounts')}>
          <Gauge size={16} aria-hidden="true" />
        </a>
        {!phoneMode() && usage}
        <a href="#/settings" className="icon-btn" aria-label={t('nav.settings')} title={t('nav.settings')}>
          <Gear size={16} aria-hidden="true" />
        </a>
      </div>
    );
  }
  return (
    <footer className="sidebar-foot">
      {accounts.length > 0 && (
        <ul className="foot-quota" aria-label={t('nav.accounts')}>
          {accounts.map((a) => {
            const head = headlineWindow(a.windows);
            const pct = head.win?.remaining_percent ?? null;
            const level = quotaLevel(pct);
            const name = footName(a, data?.accounts ?? []);
            const reset = footReset(head.win?.resets_at, lang, settings.clock);
            const windowName = head.weekly ? t('acct.week') : t('acct.five');
            const tip = [
              maskEmails(`${a.provider_name} · ${a.label || name}${a.email ? ` (${a.email})` : ''}`, settings.privacy.mask),
              `${windowName} ${fmtPercent(pct)}`,
              reset && t('quota.resetsAt', { when: reset }),
            ]
              .filter(Boolean)
              .join(' · ');
            return (
              <li key={a.id} className={`lv-${level}${a.id === top ? ' foot-top' : ''}`} title={tip}>
                <ProviderMark provider={a.provider} size={12} />
                <span className="foot-name" aria-hidden="true">
                  {a.id === top && <Zap size={10} aria-hidden="true" className="foot-zap" />}
                  {maskEmails(name, settings.privacy.mask)}
                </span>
                <span className="foot-weekly" aria-hidden="true" title={head.weekly ? t('quota.weeklyOnly') : undefined}>
                  {head.weekly ? t('quota.weekShort') : ''}
                </span>
                <span className="foot-track" aria-hidden="true">
                  <span style={{ transform: `scaleX(${Math.max(0, Math.min(100, pct ?? 0)) / 100})` }} />
                </span>
                <b aria-hidden="true">{fmtPercent(pct)}</b>
                <span className="foot-reset" aria-hidden="true">
                  {reset}
                </span>
                <span className="sr-only">{tip}</span>
              </li>
            );
          })}
        </ul>
      )}
      <div className="foot-row">
        {agents}
        <a href="#/accounts" className="foot-link" title={t('nav.accounts')}>
          <Gauge size={15} aria-hidden="true" />
          <span>{t('nav.accounts')}</span>
          {more > 0 && <span className="foot-more">+{more}</span>}
        </a>
        {!phoneMode() && usage}
        <a href="#/settings" className="icon-btn" aria-label={t('nav.settings')} title={t('nav.settings')}>
          <Gear size={16} aria-hidden="true" />
        </a>
      </div>
    </footer>
  );
}
