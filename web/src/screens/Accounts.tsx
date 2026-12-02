import { useState, type MouseEvent, type ReactNode } from 'react';
import { ChevronDown, ChevronLeft, ChevronRight, Clock, Pencil, Plus, Power, Radio, RefreshCw, RotateCcw, Zap } from 'lucide-react';
import { api } from '../api';
import { phoneMode } from '../lib/phone';
import { AddAccountDialog, EditAccountDialog } from '../components/AccountDialogs';
import { QuotaDetails } from '../components/QuotaDetails';
import { ProfileSection } from '../components/AccountProfile';
import { ProviderMark, Skeleton, StateCard } from '../components/ui';
import { useT, type TFn, type TKey } from '../i18n';
import {
  accountName,
  fmtDate,
  fmtDuration,
  fmtPercent,
  fmtRelative,
  fmtTime,
  maskEmail,
  maskEmails,
  pickWindows,
  quotaLevel,
  rankedAccounts,
  secondsUntil,
  type Lang,
} from '../lib/format';
import { useDashboard, useSettings } from '../state/app';
import type { BurnRecommendation, PublicAccount, QuotaWindow, TimelineEvent } from '../types';

// Weekly resets are already on every account row; the schedule only lists what is not.
const TIMELINE_KEYS: Record<string, TKey> = {
  banked_expiry: 'acct.tlBanked',
  renewal: 'acct.tlRenewal',
  promo_expiry: 'acct.tlPromo',
};

/** When a window resets: a short clock time or date for the row, with the countdown for tooltips. */
function resetText(w: QuotaWindow | null, t: TFn, lang: Lang, clock: '24h' | '12h'): { short: string; full: string } {
  const left = secondsUntil(w?.resets_at);
  if (!w || left === null) return { short: '—', full: t('acct.noReset') };
  if (left <= 0) return { short: t('acct.resetSoon'), full: t('acct.resetSoon') };
  const when = left > 20 * 3600 ? fmtDate(w.resets_at, lang) : fmtTime(w.resets_at, lang, clock);
  return { short: when, full: t('acct.resetIn', { time: fmtDuration(left, lang), when }) };
}

/** One limit on an account row: short label, grey bar, % left and when it resets. */
function WindowCell({ label, aria, window: w }: { label: string; aria: string; window: QuotaWindow | null }) {
  const { t, lang } = useT();
  const { settings } = useSettings();
  const pct = w?.remaining_percent;
  const level = quotaLevel(pct);
  const value = typeof pct === 'number' ? Math.max(0, Math.min(100, pct)) : 0;
  const reset = resetText(w, t, lang, settings.clock);
  return (
    <div className={`acct-win lv-${level}`}>
      <span className="acct-win-label" aria-hidden="true">
        {label}
      </span>
      <div
        className="acct-win-track"
        role="meter"
        aria-label={t('acct.meterAria', { label: aria })}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={level === 'unknown' ? undefined : Math.round(value)}
        aria-valuetext={level === 'unknown' ? t('acct.noData') : t('acct.left', { pct: Math.round(value) })}
      >
        <span style={{ transform: `scaleX(${value / 100})` }} />
      </div>
      <b className="acct-win-pct" aria-hidden="true">
        {level === 'critical' ? '▲ ' : level === 'low' ? '◆ ' : ''}
        {fmtPercent(pct)}
      </b>
      <span className="acct-win-reset" title={reset.full}>
        <Clock size={12} aria-hidden="true" />
        <span aria-hidden="true">{reset.short}</span>
        <span className="sr-only">{reset.full}</span>
      </span>
    </div>
  );
}

function AccountRow({ account, rec, onEdit }: { account: PublicAccount; rec?: BurnRecommendation; onEdit: () => void }) {
  const { t, lang } = useT();
  const { settings } = useSettings();
  const dashboard = useDashboard();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const { five, week } = pickWindows(account.windows);
  const name = maskEmails(accountName(account), settings.privacy.mask);
  const email = maskEmail(account.email, settings.privacy.mask);
  // The plan only when the name does not already say it ("Codex Demo" + Plus, not "Max 5x" twice).
  const plan = account.plan && !name.toLowerCase().includes(account.plan.toLowerCase()) ? account.plan : '';
  const banked = account.banked_resets.length;
  const earliest = account.banked_resets
    .map((b) => b.expires_at)
    .filter((v): v is string => Boolean(v))
    .sort()[0];
  const bankedText = banked > 0 ? t('acct.banked', { n: banked, when: earliest ? fmtDate(earliest, lang) : '—' }) : '';
  const top = rec?.rank === 1 && account.enabled;
  // Plans without a 5-hour limit (Codex above $100) leave the 5h column empty.
  const showFive = Boolean(five || !week);
  const syncError = error ?? account.last_error;
  const detailsLabel = t(!phoneMode() && account.provider === 'claude' ? 'acct.profileDetails' : 'acct.details');
  const detailsId = `acct-more-${account.id}`;
  const synced = t('acct.synced', { when: fmtRelative(account.last_synced_at, lang) });

  const refresh = () => {
    setBusy(true);
    setError(null);
    api
      .refreshOne(account.id, lang)
      .then(dashboard.set, (e: unknown) => setError(e instanceof Error ? e.message : String(e)))
      .finally(() => setBusy(false));
  };
  // A click anywhere on the row opens the details; its buttons keep their own action.
  const onRowClick = (e: MouseEvent) => {
    if ((e.target as HTMLElement).closest('button, a, input')) return;
    if (window.getSelection()?.toString()) return;
    setOpen((v) => !v);
  };

  return (
    <li className={`acct-row${account.enabled ? '' : ' disabled'}${open ? ' open' : ''}`}>
      <div className="acct-line" onClick={onRowClick}>
        <div className="acct-id">
          {top && (
            <span className="acct-top" role="img" aria-label={t('acct.topPick')} title={rec?.headline ? `${t('acct.topPick')} · ${rec.headline}` : t('acct.topPick')}>
              <Zap size={13} aria-hidden="true" />
            </span>
          )}
          <ProviderMark provider={account.provider} size={14} title={account.provider_name} />
          <span className="acct-name" title={email || undefined}>
            {name}
          </span>
          {plan && <span className="acct-plan">{plan}</span>}
          {banked > 0 && (
            <span className="acct-banked" role="img" aria-label={bankedText} title={bankedText}>
              <RotateCcw size={12} aria-hidden="true" />×{banked}
            </span>
          )}
          {!account.enabled && (
            <span className="acct-paused" role="img" aria-label={t('acct.disabled')} title={`${t('acct.disabled')} · ${t('edit.enabledHelp')}`}>
              <Power size={13} aria-hidden="true" />
            </span>
          )}
        </div>
        {showFive ? (
          <WindowCell label={t('acct.fiveShort')} aria={t('acct.five')} window={five} />
        ) : (
          <span className="acct-win acct-win-none" aria-hidden="true" />
        )}
        <WindowCell label={t('acct.weekShort')} aria={t('acct.week')} window={week} />
        <div className="acct-actions">
          {!phoneMode() && <><button type="button" className="icon-btn" aria-label={t('acct.refresh')} title={`${t('acct.refresh')} · ${synced}`} disabled={busy} onClick={refresh}>
            <RefreshCw size={14} aria-hidden="true" className={busy ? 'spin' : undefined} />
          </button>
          <button type="button" className="icon-btn" aria-label={t('acct.edit')} title={t('acct.edit')} onClick={onEdit}>
            <Pencil size={14} aria-hidden="true" />
          </button></>}
          <button
            type="button"
            className="icon-btn acct-chevron"
            aria-label={detailsLabel}
            title={detailsLabel}
            aria-expanded={open}
            aria-controls={detailsId}
            onClick={() => setOpen((v) => !v)}
          >
            <ChevronDown size={15} aria-hidden="true" />
          </button>
        </div>
      </div>
      {syncError && (
        <p className="acct-error" role="alert">
          {t('acct.syncError', { msg: syncError })}
        </p>
      )}
      {open && (
        <div className="acct-more" id={detailsId}>
          <p>{[account.plan, email, synced].filter(Boolean).join(' · ')}</p>
          {rec?.headline && (
            <p>
              {top && <Zap size={12} aria-hidden="true" className="acct-more-zap" />}
              {t('acct.rank', { n: rec.rank })} · {rec.headline}
            </p>
          )}
          <QuotaDetails account={account} clock={settings.clock} />
          {bankedText && <p>{bankedText}</p>}
          {!phoneMode() && <ProfileSection account={account} />}
        </div>
      )}
    </li>
  );
}

function timelineText(e: TimelineEvent, t: TFn): string {
  const key = TIMELINE_KEYS[e.kind];
  return key ? t(key, { name: e.account_label }) : e.title || e.account_label;
}

/** A section under the list that starts folded: a header button, the body once opened. */
function Fold({ id, title, extra, children }: { id: string; title: string; extra?: ReactNode; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <section className={`acct-fold${open ? ' open' : ''}`} aria-labelledby={`${id}-h`}>
      <div className="acct-fold-head">
        <h2 id={`${id}-h`}>
          <button type="button" aria-expanded={open} aria-controls={id} onClick={() => setOpen((v) => !v)}>
            <ChevronRight size={14} aria-hidden="true" className="acct-fold-chev" />
            {title}
          </button>
        </h2>
        {extra}
      </div>
      {open && (
        <div id={id} className="acct-fold-body">
          {children}
        </div>
      )}
    </section>
  );
}

export function Accounts() {
  const { settings } = useSettings();
  const { t, lang } = useT();
  const dashboard = useDashboard();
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
    setError(null);
    api
      .refreshNews()
      .then(dashboard.refresh, (e: unknown) => setError(e instanceof Error ? e.message : String(e)))
      .finally(() => setNewsBusy(false));
  };

  // Already in the advisor's order, so the list itself is the recommendation.
  const accounts = data ? [...rankedAccounts(data.accounts, data.recommendations), ...data.accounts.filter((a) => !a.enabled)] : [];
  const recs = new Map((data?.recommendations ?? []).map((r) => [r.account_id, r]));
  const editingAccount = accounts.find((a) => a.id === editing);
  const forecast = data?.news.codex_forecast?.prob_24h;
  const timeline = (data?.timeline ?? []).filter((e) => e.days_from_now <= 14 && e.kind in TIMELINE_KEYS).slice(0, 12);
  const urgent = timeline.filter((e) => e.urgent).length;
  const news = data?.news.feed_items.slice(0, 5) ?? [];
  const updated = data ? t('acct.dashboardUpdated', { when: fmtRelative(data.generated_at, lang) }) : '';

  return (
    <div className="app">
      <main id="main" className="page acct-page">
        <header className="acct-head">
          <a href="#/" className="icon-btn" aria-label={t('nav.workspace')} title={t('nav.workspace')}>
            <ChevronLeft size={18} aria-hidden="true" />
          </a>
          <h1>
            {t('acct.title')}
            {data && data.accounts.length > 0 && <span className="acct-count">{data.accounts.length}</span>}
          </h1>
          <span className="grow" />
          {data && (
            <span className="acct-synced">
              {updated}
            </span>
          )}
          {!phoneMode() && <><button
            type="button"
            className="icon-btn"
            aria-label={t('acct.syncNow')}
            title={t('acct.syncNow')}
            disabled={syncing || !data}
            onClick={syncAll}
          >
            <RefreshCw size={16} aria-hidden="true" className={syncing ? 'spin' : undefined} />
          </button>
          <button type="button" className="icon-btn icon-act" aria-label={t('acct.add')} title={t('acct.add')} onClick={() => setAdding(true)}>
            <Plus size={18} aria-hidden="true" />
          </button></>}
        </header>

        {error && (
          <p className="inline-error" role="alert">
            {t('common.failed', { msg: error })}
          </p>
        )}
        {data && dashboard.error && <p className="banner" role="status">{t('state.reconnecting')}</p>}
        {!data && dashboard.loading && <Skeleton lines={8} />}
        {!data && dashboard.error && (
          <StateCard tone="error" title={t('state.offlineTitle')} body={t('state.offlineBody')} action={{ label: t('common.retry'), onClick: dashboard.refresh }} />
        )}
        {data && data.accounts.length === 0 && (
          <StateCard title={t('acct.emptyTitle')} body={t(phoneMode() ? 'acct.emptyPhone' : 'acct.emptyBody')} action={phoneMode() ? undefined : { label: t('acct.add'), onClick: () => setAdding(true) }} />
        )}

        {accounts.length > 0 && (
          <ul className="acct-list" aria-label={t('acct.title')}>
            {accounts.map((a) => (
              <AccountRow key={a.id} account={a} rec={recs.get(a.id)} onEdit={() => setEditing(a.id)} />
            ))}
          </ul>
        )}

        {timeline.length > 0 && (
          <Fold
            id="acct-timeline"
            title={t('acct.timeline')}
            extra={
              urgent > 0 && (
                <span className="acct-fold-note lv-low" title={t('acct.atRisk')}>
                  <b>◆ {urgent}</b>
                  <span className="sr-only">{t('acct.atRisk')}</span>
                </span>
              )
            }
          >
            <ul className="timeline">
              {timeline.map((e) => (
                <li key={e.id}>
                  <span className="tl-date">{fmtDate(e.at, lang)}</span>
                  {e.provider ? <ProviderMark provider={e.provider} size={13} /> : <span className="tl-mark" aria-hidden="true" />}
                  <span className="tl-text">{maskEmails(timelineText(e, t), settings.privacy.mask)}</span>
                  {e.urgent && (
                    <span className="tl-warn" title={t('acct.atRisk')}>
                      ◆<span className="sr-only">{t('acct.atRisk')}</span>
                    </span>
                  )}
                </li>
              ))}
            </ul>
          </Fold>
        )}

        {data && (news.length > 0 || forecast != null || data.news.fetch_error) && (
          <Fold
            id="acct-news"
            title={t('acct.news')}
            extra={
              <>
                {forecast != null && (
                  <span className="acct-fold-note" title={t('acct.forecast')}>
                    <Radio size={12} aria-hidden="true" />
                    <span className="sr-only">{t('acct.forecast')}</span>
                    <span aria-hidden="true">Codex 24h</span> <b>{fmtPercent(forecast)}</b>
                  </span>
                )}
                {!phoneMode() && <button type="button" className="icon-btn" aria-label={t('acct.newsRefresh')} title={t('acct.newsRefresh')} disabled={newsBusy} onClick={refreshNews}>
                  <RefreshCw size={14} aria-hidden="true" className={newsBusy ? 'spin' : undefined} />
                </button>}
              </>
            }
          >
            {news.length > 0 && (
              <ul className="news">
                {news.map((n) => (
                  <li key={n.id}>
                    {n.url ? (
                      <a href={n.url} target="_blank" rel="noreferrer noopener">
                        {n.title || n.text}
                      </a>
                    ) : (
                      <span>{n.title || n.text}</span>
                    )}
                    <span className="news-meta">
                      {n.is_reset_signal && (
                        <span className="news-signal" role="img" aria-label={t('acct.resetSignal')} title={t('acct.resetSignal')}>
                          <Radio size={12} aria-hidden="true" />
                        </span>
                      )}
                      {[n.author, fmtRelative(n.published_at, lang)].filter(Boolean).join(' · ')}
                    </span>
                  </li>
                ))}
              </ul>
            )}
            {data.news.fetch_error && <p className="inline-error small">{t('common.failed', { msg: data.news.fetch_error })}</p>}
          </Fold>
        )}
      </main>
      {adding && <AddAccountDialog onClose={() => setAdding(false)} />}
      {editingAccount && <EditAccountDialog account={editingAccount} onClose={() => setEditing(null)} />}
    </div>
  );
}
