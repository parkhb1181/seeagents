import { useState } from 'react';
import { Pencil, Plus, RefreshCw } from 'lucide-react';
import { api } from '../api';
import { AddAccountDialog, EditAccountDialog } from '../components/AccountDialogs';
import { QuotaBar, Skeleton, StateCard } from '../components/ui';
import { useT, type TKey } from '../i18n';
import {
  accountName,
  fmtDate,
  fmtDuration,
  fmtPercent,
  fmtRelative,
  fmtTime,
  maskEmail,
  pickWindows,
  providerMark,
  rankedAccounts,
  secondsUntil,
} from '../lib/format';
import { useData, useSettings } from '../state/app';
import type { PublicAccount, QuotaWindow, TimelineEvent } from '../types';

const TIMELINE_KEYS: Record<string, TKey> = {
  weekly_reset: 'acct.tlWeekly',
  banked_expiry: 'acct.tlBanked',
  renewal: 'acct.tlRenewal',
  promo_expiry: 'acct.tlPromo',
};

function ResetLine({ window: w }: { window: QuotaWindow | null }) {
  const { t, lang } = useT();
  const { settings } = useSettings();
  const left = secondsUntil(w?.resets_at);
  if (!w || left === null) return <span className="muted small">{t('acct.noReset')}</span>;
  if (left <= 0) return <span className="muted small">{t('acct.resetSoon')}</span>;
  const when = left > 20 * 3600 ? fmtDate(w.resets_at, lang) : fmtTime(w.resets_at, lang, settings.clock);
  return <span className="muted small">{t('acct.resetIn', { time: fmtDuration(left, lang), when })}</span>;
}

function AccountCard({ account, onEdit }: { account: PublicAccount; onEdit: () => void }) {
  const { t, lang } = useT();
  const { settings } = useSettings();
  const { dashboard } = useData();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { five, week } = pickWindows(account.windows);
  const banked = account.banked_resets.length;
  const earliest = account.banked_resets
    .map((b) => b.expires_at)
    .filter((v): v is string => Boolean(v))
    .sort()[0];

  const refresh = () => {
    setBusy(true);
    setError(null);
    api
      .refreshOne(account.id, lang)
      .then(dashboard.set, (e: unknown) => setError(e instanceof Error ? e.message : String(e)))
      .finally(() => setBusy(false));
  };

  return (
    <article className={`card account${account.enabled ? '' : ' disabled'}`}>
      <header className="account-head">
        <span className="pmark" aria-hidden="true">
          {providerMark(account.provider)}
        </span>
        <div className="account-name">
          <h3>{accountName(account)}</h3>
          <span className="muted small email">
            {[account.provider_name, maskEmail(account.email, settings.privacy.mask)].filter(Boolean).join(' · ')}
          </span>
        </div>
        {account.plan && <span className="tag">{account.plan}</span>}
        {!account.enabled && <span className="tag">{t('acct.disabled')}</span>}
      </header>
      {(five || !week) && (
        <div className="account-window">
          <QuotaBar thick label={t('acct.five')} remaining={five?.remaining_percent} />
          <ResetLine window={five} />
        </div>
      )}
      <div className="account-window">
        <QuotaBar thick label={t('acct.week')} remaining={week?.remaining_percent} />
        <ResetLine window={week} />
      </div>
      <p className="account-extra">
        {banked > 0
          ? t('acct.banked', { n: banked, when: earliest ? fmtDate(earliest, lang) : '—' })
          : t('acct.noBanked')}
      </p>
      {(error || account.last_error) && (
        <p className="inline-error small" role="alert">
          {t('acct.syncError', { msg: error ?? account.last_error ?? '' })}
        </p>
      )}
      <footer className="account-foot">
        <span className="muted small">{t('acct.synced', { when: fmtRelative(account.last_synced_at, lang) })}</span>
        <span className="grow" />
        <button type="button" className="icon-btn" aria-label={t('acct.refresh')} title={t('acct.refresh')} disabled={busy} onClick={refresh}>
          <RefreshCw size={15} aria-hidden="true" className={busy ? 'spin' : undefined} />
        </button>
        <button type="button" className="icon-btn" aria-label={t('acct.edit')} title={t('acct.edit')} onClick={onEdit}>
          <Pencil size={15} aria-hidden="true" />
        </button>
      </footer>
    </article>
  );
}

function timelineText(e: TimelineEvent, t: (k: TKey, p?: Record<string, string | number>) => string): string {
  const key = TIMELINE_KEYS[e.kind];
  return key ? t(key, { name: e.account_label }) : e.title || e.account_label;
}

export function Accounts() {
  const { t, lang } = useT();
  const { dashboard } = useData();
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [newsBusy, setNewsBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const data = dashboard.data;

  const syncAll = () => {
    setSyncing(true);
    setError(null);
    api
      .refreshAll(lang)
      .then(dashboard.set, (e: unknown) => setError(e instanceof Error ? e.message : String(e)))
      .finally(() => setSyncing(false));
  };
  const refreshNews = () => {
    setNewsBusy(true);
    api
      .refreshNews()
      .then(dashboard.refresh, () => {})
      .finally(() => setNewsBusy(false));
  };

  const accounts = data ? [...rankedAccounts(data.accounts, data.recommendations), ...data.accounts.filter((a) => !a.enabled)] : [];
  const recs = data?.recommendations.slice(0, 3) ?? [];
  const editingAccount = accounts.find((a) => a.id === editing);
  const forecast = data?.news.codex_forecast;
  const timeline = (data?.timeline ?? []).filter((e) => e.days_from_now <= 14).slice(0, 12);

  return (
    <div className="app">
      <main id="main" className="page">
        <a href="#/" className="back-link">
          {t('nav.back')}
        </a>
        <header className="page-head">
          <div>
            <h1>{t('acct.title')}</h1>
            <p className="muted">
              {data
                ? t('acct.subtitle', { n: data.accounts.length, when: fmtRelative(data.generated_at, lang) })
                : t('common.loading')}
            </p>
          </div>
          <div className="btn-row">
            <button type="button" className="icon-btn" aria-label={t('acct.syncNow')} title={t('acct.syncNow')} disabled={syncing || !data} onClick={syncAll}>
              <RefreshCw size={17} aria-hidden="true" className={syncing ? 'spin' : undefined} />
            </button>
            <button type="button" className="icon-btn icon-act" aria-label={t('acct.add')} title={t('acct.add')} onClick={() => setAdding(true)}>
              <Plus size={18} aria-hidden="true" />
            </button>
          </div>
        </header>

        {error && (
          <p className="inline-error" role="alert">
            {t('common.failed', { msg: error })}
          </p>
        )}
        {!data && dashboard.loading && <Skeleton lines={8} />}
        {!data && dashboard.error && (
          <StateCard tone="error" title={t('state.offlineTitle')} body={t('state.offlineBody')} action={{ label: t('common.retry'), onClick: dashboard.refresh }} />
        )}
        {data && data.accounts.length === 0 && (
          <StateCard title={t('acct.emptyTitle')} body={t('acct.emptyBody')} action={{ label: t('acct.add'), onClick: () => setAdding(true) }} />
        )}

        {recs.length > 0 && (
          <section aria-labelledby="order-h">
            <h2 id="order-h">{t('acct.useNext')}</h2>
            <div className="rec-grid">
              {recs.map((r) => (
                <article key={r.account_id} className={`card rec${r.rank === 1 ? ' rec-top' : ''}`}>
                  <div className="rec-head">
                    <span className="rank">{t('acct.rank', { n: r.rank })}</span>
                    <span className="pmark" aria-hidden="true">
                      {providerMark(r.provider)}
                    </span>
                  </div>
                  <h3>{r.label || r.provider_name}</h3>
                  <p>{r.headline}</p>
                  <div className="rec-stats">
                    <span>
                      {t('acct.fiveShort')} <b>{fmtPercent(r.session_remaining)}</b>
                    </span>
                    <span>
                      {t('acct.weekShort')} <b>{fmtPercent(r.weekly_remaining)}</b>
                    </span>
                    {r.banked_count > 0 && (
                      <span>
                        {t('acct.bankedShort')} <b>{r.banked_count}</b>
                      </span>
                    )}
                  </div>
                </article>
              ))}
            </div>
          </section>
        )}

        {accounts.length > 0 && (
          <section aria-labelledby="acc-h">
            <h2 id="acc-h">{t('acct.accounts')}</h2>
            <div className="account-grid">
              {accounts.map((a) => (
                <AccountCard key={a.id} account={a} onEdit={() => setEditing(a.id)} />
              ))}
            </div>
          </section>
        )}

        {data && data.accounts.length > 0 && (
          <div className="two-col">
            <section className="card" aria-labelledby="tl-h">
              <h2 id="tl-h">{t('acct.timeline')}</h2>
              {timeline.length === 0 ? (
                <p className="muted">{t('acct.timelineEmpty')}</p>
              ) : (
                <ul className="timeline">
                  {timeline.map((e) => (
                    <li key={e.id}>
                      <span className="tl-date">{fmtDate(e.at, lang)}</span>
                      <span className="pmark pmark-small" aria-hidden="true">
                        {e.provider ? providerMark(e.provider) : '·'}
                      </span>
                      <span className="tl-text">{timelineText(e, t)}</span>
                      {e.urgent && <span className="tag tag-warn">◆ {t('acct.atRisk')}</span>}
                    </li>
                  ))}
                </ul>
              )}
            </section>
            <section className="card" aria-labelledby="news-h">
              <h2 id="news-h">{t('acct.news')}</h2>
              {forecast?.prob_24h !== null && forecast?.prob_24h !== undefined && (
                <div className="forecast">
                  <span>{t('acct.forecast')}</span>
                  <b>{fmtPercent(forecast.prob_24h)}</b>
                </div>
              )}
              {data.news.feed_items.length === 0 ? (
                <p className="muted">{t('acct.newsEmpty')}</p>
              ) : (
                <ul className="news">
                  {data.news.feed_items.slice(0, 5).map((n) => (
                    <li key={n.id}>
                      {n.url ? (
                        <a href={n.url} target="_blank" rel="noreferrer noopener">
                          {n.title || n.text}
                        </a>
                      ) : (
                        <span>{n.title || n.text}</span>
                      )}
                      <span className="muted small">
                        {[n.author, fmtRelative(n.published_at, lang)].filter(Boolean).join(' · ')}
                        {n.is_reset_signal && ` · ${t('acct.resetSignal')}`}
                      </span>
                    </li>
                  ))}
                </ul>
              )}
              {data.news.fetch_error && <p className="inline-error small">{t('common.failed', { msg: data.news.fetch_error })}</p>}
              <button type="button" className="icon-btn" aria-label={t('acct.newsRefresh')} title={t('acct.newsRefresh')} disabled={newsBusy} onClick={refreshNews}>
                <RefreshCw size={15} aria-hidden="true" className={newsBusy ? 'spin' : undefined} />
              </button>
            </section>
          </div>
        )}
      </main>
      {adding && <AddAccountDialog onClose={() => setAdding(false)} />}
      {editingAccount && <EditAccountDialog account={editingAccount} onClose={() => setEditing(null)} />}
    </div>
  );
}
