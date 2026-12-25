import { syncErrorText, syncTimeText } from '../components/QuotaDetails';
import { SessionLabel } from '../components/SessionLabel';
import { useEffect, useMemo, useState } from 'react';
import { ExternalLink, Power, RefreshCw, Settings as Gear } from 'lucide-react';
import { api } from '../api';
import { Mark, QuotaBar, Skeleton, StatusDot, Wordmark } from '../components/ui';
import { useT } from '../i18n';
import { fmtDate, maskEmails, modelName, fmtPercent, fmtRelative, overallQuota, pickWindows, displayAccounts, allQuotaFailed, topRecommendation } from '../lib/format';
import { conversationMap, headsOnly } from '../lib/conversations';
import { usePoll } from '../lib/poll';
import { currentWindows } from '../lib/quota';
import { allSessions, byUrgency, countStatuses, folderOf, isListed, sessionKey } from '../lib/status';
import { useData, useSettings } from '../state/app';

/** The tray lives in its own small window; links target the named main window. */
const MAIN_WINDOW = 'seeagents-main';

/**
 * True from the moment the popover is left until the saved settings were asked for again
 * after it is shown: the window only hides, so it would come back with old settings.
 */
function useShownAgain(recheck: () => Promise<void>): boolean {
  const [waiting, setWaiting] = useState(false);
  useEffect(() => {
    let left = false;
    let visit = 0;
    const leave = () => { left = true; visit++; setWaiting(true); };
    const back = () => {
      if (!left || document.hidden) return;
      left = false;
      const mine = visit;
      // Without an answer the addresses stay hidden, and the next visit asks again.
      recheck().then(() => { if (mine === visit) setWaiting(false); }, () => { left = true; });
    };
    const change = () => document.hidden ? leave() : back();
    window.addEventListener('blur', leave);
    window.addEventListener('focus', back);
    document.addEventListener('visibilitychange', change);
    return () => {
      window.removeEventListener('blur', leave);
      window.removeEventListener('focus', back);
      document.removeEventListener('visibilitychange', change);
    };
  }, [recheck]);
  return waiting;
}

/** Tray popover, 380×600, rendered in a frameless window by the desktop shell. */
export function Tray() {
  const { t, lang } = useT();
  const { board, dashboard } = useData();
  const { settings, loaded, recheck } = useSettings();
  const waiting = useShownAgain(recheck);
  const hideEmails = !loaded || waiting || settings.privacy.mask;
  const mask = (text: string) => maskEmails(text, hideEmails);
  const [syncing, setSyncing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const data = dashboard.data;
  const initialLoading = (!data && dashboard.loading) || (!board.data && board.loading);
  const links = usePoll(api.conversationLinks, 15_000, { pauseWhenHidden: true });
  const chats = useMemo(() => conversationMap(links.data ?? []), [links.data]);
  // The same sessions as on the work screen.
  const sessions = headsOnly(allSessions(board.data), chats).filter(s => isListed(s, settings));
  const counts = countStatuses(sessions);
  const attention = byUrgency(sessions.filter((s) => s.status !== 'done')).slice(0, 5);
  const accounts = data ? displayAccounts(data.accounts, data.recommendations) : [];
  const top = data && topRecommendation(accounts, data.recommendations);
  const overall = data ? overallQuota(data.accounts) : null;

  const sync = () => {
    setSyncing(true);
    setError(null);
    board.refresh();
    api
      .refreshAll(lang)
      .then(dashboard.set, (e: unknown) => setError(e instanceof Error ? e.message : String(e)))
      .finally(() => setSyncing(false));
  };
  const quit = () => {
    api.quitApp().catch(() => {});
    window.close();
  };

  const summary = (['needs', 'running', 'failed', 'stopped'] as const)
    .filter((s) => counts[s] > 0)
    .map((s) => `${t(`status.${s}`)} ${counts[s]}`)
    .join(' · ');
  const topDetail = top
    ? [
        `${t('acct.fiveShort')} ${fmtPercent(top.session_remaining)}`,
        `${t('acct.weekShort')} ${fmtPercent(top.weekly_remaining)}`,
        top.banked_count > 0 ? `${t('acct.bankedShort')} ${top.banked_count}` : '',
      ]
        .filter(Boolean)
        .join(' · ')
    : '';

  return (
    <div className="tray">
      <header className="tray-head">
        <Mark size={24} />
        <Wordmark />
        {overall !== null && <span className="muted small">{t('tray.overall', { pct: overall })}</span>}
        <span className="grow" />
        <button type="button" className="icon-btn" aria-label={t('tray.refresh')} title={t('tray.refresh')} disabled={syncing} onClick={sync}>
          <RefreshCw size={15} aria-hidden="true" className={syncing ? 'spin' : undefined} />
        </button>
        <a href="#/" target={MAIN_WINDOW} className="icon-btn" aria-label={t('tray.openMain')} title={t('tray.openMain')}>
          <ExternalLink size={15} aria-hidden="true" />
        </a>
      </header>

      <main id="main" className="tray-body">
        {error && <p className="inline-error" role="alert">{t('common.failed', { msg: mask(error) })}</p>}
        {initialLoading && <Skeleton lines={6} />}
        {!data && !board.data && board.error && !board.loading && (
          <div className="inline-error" role="alert">
            {t('state.offlineTitle')}{' '}
            <button type="button" className="link-btn" onClick={board.refresh}>
              {t('common.retry')}
            </button>
          </div>
        )}

        {!initialLoading && allQuotaFailed(accounts) && <p className="muted small" role="status">{t('acct.allFailed')}</p>}
        {!initialLoading && top && (
          <section className="tray-pick" aria-labelledby="t-pick">
            <h2 id="t-pick">{t('acct.useNext')}</h2>
            <div className="tray-pick-row">
              <span className="rank">{t('acct.rank', { n: 1 })}</span>
              <b>{mask(top.label || top.provider_name)}</b>
            </div>
            <span className="small">{topDetail}</span>
          </section>
        )}

        {!initialLoading && board.data && (
          <section aria-labelledby="t-ag">
            <div className="tray-sec-head">
              <h2 id="t-ag">{t('tray.agents')}</h2>
              <span className="muted small">{summary}</span>
            </div>
            {attention.length === 0 ? (
              <p className="muted small">{t('tray.noAgents')}</p>
            ) : (
              <ul className="tray-agents">
                {attention.map((s) => (
                  <li key={sessionKey(s)}>
                    <a href={`#/?open=${encodeURIComponent(sessionKey(s))}`} target={MAIN_WINDOW}>
                      <StatusDot status={s.status} />
                      <SessionLabel
                        title={mask(settings.sessionMeta?.[sessionKey(s)]?.title?.trim() || s.title || t('sidebar.untitled'))}
                        project={mask(folderOf(s))}
                      />
                      <span className={`small st-${s.status}`}>{t(`status.${s.status}`)}</span>
                    </a>
                  </li>
                ))}
              </ul>
            )}
          </section>
        )}

        {!initialLoading && accounts.length > 0 && (
          <section aria-labelledby="t-lim">
            <h2 id="t-lim">{t('tray.limits')}</h2>
            <ul className="tray-limits">
              {accounts.map((a) => {
                const { five, week } = pickWindows(currentWindows(a));
                const banked = a.banked_resets.map((b) => b.expires_at).filter((v): v is string => Boolean(v)).sort()[0];
                return (
                  <li key={a.id}>
                    <span className="tray-acct wrap-anywhere">
                      {modelName(a, data?.accounts ?? [], hideEmails)}
                      {banked && <span className="muted small"> · {t('acct.banked', { n: a.banked_resets.length, when: fmtDate(banked, lang) })}</span>}
                      {a.last_error && <span className="muted small block">{t('usage.syncFailed')} · {syncTimeText(a, t, lang)} · {syncErrorText(a.last_error, t, hideEmails)}</span>}
                    </span>
                    <QuotaBar label={t('acct.fiveShort')} remaining={five?.remaining_percent} />
                    <QuotaBar label={t('acct.weekShort')} remaining={week?.remaining_percent} />
                  </li>
                );
              })}
            </ul>
          </section>
        )}
      </main>

      <footer className="tray-foot">
        <a href="#/settings" target={MAIN_WINDOW} className="icon-btn" aria-label={t('nav.settings')} title={t('nav.settings')}>
          <Gear size={16} aria-hidden="true" />
        </a>
        <span className="muted small grow center">{data ? t('acct.dashboardUpdated', { when: fmtRelative(data.generated_at, lang) }) : ''}</span>
        <button type="button" className="icon-btn" aria-label={t('tray.quit')} title={t('tray.quit')} onClick={quit}>
          <Power size={16} aria-hidden="true" />
        </button>
      </footer>
    </div>
  );
}
