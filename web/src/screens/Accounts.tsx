import { refreshErrorStatus } from '../lib/poll';
import { errorText } from '../lib/apiError';
import { useEffect, useRef, useState, type MouseEvent, type ReactNode } from 'react';
import { BarChart3, Check, ChevronDown, ChevronLeft, ChevronRight, Pencil, Plus, Power, Radio, RefreshCw, RotateCcw } from 'lucide-react';
import { api, type AccountSelection } from '../api';
import { phoneMode } from '../lib/phone';
import { AddAccountDialog, EditAccountDialog } from '../components/AccountDialogs';
import { QuotaDetails, syncErrorText, syncTimeText } from '../components/QuotaDetails';
import { QuotaCells } from '../components/QuotaTable';
import { ProfileSection } from '../components/AccountProfile';
import { ProviderMark, Skeleton, StateCard } from '../components/ui';
import { useT, type TFn, type TKey } from '../i18n';
import { accountInUse, accountName, fmtDate, fmtPercent, fmtRelative, maskEmail, maskEmails, numberFormat, displayAccounts, allQuotaFailed, quotaEligible } from '../lib/format';
import { useDashboard, useSettings } from '../state/app';
import type { BurnRecommendation, ProviderKind, PublicAccount, TimelineEvent } from '../types';

// Weekly resets are already on every account row; the schedule only lists what is not.
const TIMELINE_KEYS: Record<string, TKey> = {
  banked_expiry: 'acct.tlBanked',
  renewal: 'acct.tlRenewal',
  promo_expiry: 'acct.tlPromo',
};

/** One account as a table row: its place in the order, who it is, its limits by column, its
 *  actions. Everything else (sync time, spending pace, CLI profile) is in the opened details. */
function AccountRow({ account, rec, onEdit, selection, switching, choose }: {
  account: PublicAccount; rec?: BurnRecommendation; onEdit: () => void;
  selection?: AccountSelection; switching: string | null; choose: (id: string) => void;
}) {
  const { t, lang } = useT();
  const { settings } = useSettings();
  const dashboard = useDashboard();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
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
  const rank = account.enabled ? rec?.rank : undefined;
  const rankText = rank ? t('acct.rank', { n: rank }) : '';
  const syncError = error ?? account.last_error;
  const activeToken = selection?.active === account.id;
  const eligible = !selection || selection.eligible.includes(account.id);
  // Switching the account on would change nothing while its service is off.
  const serviceOff = account.provider_enabled === false;
  const detailsLabel = t(!phoneMode() && account.provider === 'claude' ? 'acct.profileDetails' : 'acct.details');
  const detailsId = `acct-more-${account.id}`;
  const synced = syncTimeText(account, t, lang);
  const credits = account.extra_credits_balance == null ? null
    : numberFormat(lang, account.provider === 'claude' ? { style: 'currency', currency: 'USD' } : {}).format(account.extra_credits_balance);

  const refresh = () => {
    setBusy(true);
    setError(null);
    api
      .refreshOne(account.id, lang)
      .then(dashboard.set, (e: unknown) => setError(errorText(t, e)))
      .finally(() => setBusy(false));
  };
  // A click on the card's header opens the details; its buttons keep their own action.
  const onRowClick = (e: MouseEvent) => {
    if ((e.target as HTMLElement).closest('button, a, input')) return;
    if (window.getSelection()?.toString()) return;
    setOpen((v) => !v);
  };

  return (
    <li className={`acct-row prov-tone-${account.provider}${accountInUse(account) ? '' : ' disabled'}${open ? ' open' : ''}${rank ? ' ranked' : ''}`}>
      <div className="acct-rank">{rank && (
        <span
          className={rank === 1 ? 'acct-sticker rank-1' : 'acct-place'}
          role="img"
          aria-label={rec?.headline ? `${rankText} · ${rec.headline}` : rankText}
          title={top ? (rec?.headline ? `${t('acct.topPick')} · ${rec.headline}` : t('acct.topPick')) : rec?.headline || rankText}
        >
          <b aria-hidden="true">{rank === 1 && <i>#</i>}{rank}</b>
        </span>
      )}</div>
      <div className="acct-line" onClick={onRowClick}>
        <div className="acct-id">
          <span className="acct-mark"><ProviderMark provider={account.provider} size={16} title={account.provider_name} /></span>
          <span className="acct-name" title={email || undefined}>
            {name}
          </span>
          <span className="acct-provider">{account.provider_name}</span>
          {plan && <span className="acct-plan">{plan}</span>}
          {!account.enabled && !serviceOff && (
            <span className="acct-paused" role="img" aria-label={t('acct.disabled')} title={`${t('acct.disabled')} · ${t('edit.enabledHelp')}`}>
              <Power size={13} aria-hidden="true" />
            </span>
          )}
        </div>
      {serviceOff && <p className="acct-paused"><Power size={13} aria-hidden="true" />{t('acct.serviceOff')}</p>}
      {rec?.headline && <p className="acct-why">{rec.headline}</p>}
      {credits != null && <p>{t('quota.credits')} {credits}</p>}
      {banked > 0 && (
        <p className="quota-chips">
          {banked > 0 && (
            <span className="quota-chip acct-banked" title={bankedText}>
              <RotateCcw size={12} aria-hidden="true" />
              {bankedText}
            </span>
          )}
        </p>
      )}
      {syncError && (
        <p className="acct-error" role="alert">
          {t('acct.syncError', { msg: syncErrorText(syncError, t, settings.privacy.mask) })} · {synced}
        </p>
      )}
      {account.needs_reconnect && <p className="acct-error">{t('gpt.reconnect')}</p>}
      </div>
      <QuotaCells account={account} clock={settings.clock} />
      <div className="acct-side">
      {!phoneMode() && account.source !== 'manual' && (
        <button type="button" className="acct-token-action" aria-pressed={activeToken}
          title={t(serviceOff ? 'acct.serviceOff' : eligible ? 'gpt.scope' : 'gpt.unavailable')}
          disabled={!!switching || activeToken || !eligible || serviceOff} onClick={() => choose(account.id)}>
          {activeToken && <Check size={13} aria-hidden="true" />}
          {t(switching === account.id ? 'gpt.switching' : activeToken ? 'gpt.active' : 'gpt.use')}
        </button>
      )}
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
      {open && (
        <div className="acct-more" id={detailsId}>
          <p>{[account.plan, email, synced].filter(Boolean).join(' · ')}</p>
          {activeToken && selection?.verified_email && <p>{t('gpt.verified', { email: maskEmail(selection.verified_email, settings.privacy.mask) })}</p>}
          {(account.window_paces?.length ?? 0) > 0 && <QuotaDetails account={account} clock={settings.clock} pacesOnly />}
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

export function Accounts({ onUsage }: { onUsage?: () => void }) {
  const Page = onUsage ? 'section' : 'main';
  const { settings } = useSettings();
  const { t, lang } = useT();
  const dashboard = useDashboard();
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const [syncing, setSyncing] = useState(false);
  const [newsBusy, setNewsBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const data = dashboard.data;
  const [selection, setSelection] = useState<Record<ProviderKind, AccountSelection>>();
  const [switching, setSwitching] = useState<string | null>(null);
  const [switchError, setSwitchError] = useState('');
  const version = useRef(0);
  const onPhone = phoneMode();
  const accountKeys = JSON.stringify(data?.accounts.map(a => [a.id, a.enabled, a.last_synced_at, a.last_error]));
  useEffect(() => {
    // Without accounts nothing is asked: the answer would look into the login files.
    if (onPhone || !accountKeys || accountKeys === '[]') return;
    let live = true;
    const load = () => {
      const n = ++version.current;
      api.accountSelections().then(s => { if (live && n === version.current) setSelection(s); })
        .catch(() => { /* A card can still request a switch and show the server response. */ });
    };
    load();
    window.addEventListener('focus', load);
    return () => { live = false; window.removeEventListener('focus', load); };
  }, [onPhone, accountKeys]);
  const choose = async (provider: ProviderKind, id: string | null) => {
    if (switching) return;
    setSwitching(id ?? 'default');
    setSwitchError('');
    try {
      if (id) await api.useAccount(id);
      else await api.resetAccount(provider);
      const next = await api.accountSelections();
      ++version.current;
      setSelection(next);
    } catch (e) {
      setSwitchError(errorText(t, e));
    } finally { setSwitching(null); }
  };

  const syncAll = () => {
    setSyncing(true);
    setError(null);
    api
      .refreshAll(lang)
      .then(dashboard.set, (e: unknown) => setError(errorText(t, e)))
      .finally(() => setSyncing(false));
  };
  const refreshNews = () => {
    setNewsBusy(true);
    setError(null);
    api
      .refreshNews()
      .then(dashboard.refresh, (e: unknown) => setError(errorText(t, e)))
      .finally(() => setNewsBusy(false));
  };

  // Already in the advisor's order, so the list itself is the recommendation.
  const accounts = data ? [...displayAccounts(data.accounts, data.recommendations), ...data.accounts.filter((a) => !accountInUse(a))] : [];
  const recs = new Map((data?.recommendations ?? []).map((r) => [r.account_id, r]));
  const editingAccount = accounts.find((a) => a.id === editing);
  const forecast = data?.news.codex_forecast?.prob_24h;
  const timeline = (data?.timeline ?? []).filter((e) => e.days_from_now <= 14 && e.kind in TIMELINE_KEYS).slice(0, 12);
  const urgent = timeline.filter((e) => e.urgent).length;
  const news = data?.news.feed_items.slice(0, 5) ?? [];
  const updated = data ? t('acct.dashboardUpdated', { when: fmtRelative(data.generated_at, lang) }) : '';

  return (
    <div className="app">
      <Page id={onUsage ? undefined : 'main'} className="page acct-page" aria-label={t('acct.title')}>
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
          {onUsage && <button type="button" className="icon-btn" aria-label={t('usage.title')} title={t('usage.title')} onClick={onUsage}>
            <BarChart3 size={16} aria-hidden="true" />
          </button>}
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

        {switchError && <p className="inline-error" role="alert">{switchError}</p>}
        {!onPhone && selection && (Object.keys(selection) as ProviderKind[]).filter(p => selection[p].customized).map(p =>
          <button key={p} type="button" className="acct-token" disabled={!!switching} onClick={() => void choose(p, null)}>
            {t('gpt.restore', { provider: p === 'antigravity' ? 'Gemini' : p === 'claude' ? 'Claude' : 'Codex' })}
          </button>)}
        {error && (
          <p className="inline-error" role="alert">
            {t('common.failed', { msg: error })}
          </p>
        )}
        {data && dashboard.error && <p className="banner" role="status">{t(refreshErrorStatus(dashboard.error))}</p>}
        {!data && dashboard.loading && <Skeleton lines={8} />}
        {!data && dashboard.error && (
          <StateCard tone="error" title={t('state.offlineTitle')} body={t('state.offlineBody')} action={{ label: t('common.retry'), onClick: dashboard.refresh }} />
        )}
        {data && data.accounts.length === 0 && (
          <StateCard title={t('acct.emptyTitle')} body={t(phoneMode() ? 'acct.emptyPhone' : 'acct.emptyBody')} action={phoneMode() ? undefined : { label: t('acct.add'), onClick: () => setAdding(true) }} />
        )}

        {allQuotaFailed(accounts) && <p className="muted" role="status">{t('acct.allFailed')}</p>}
        {accounts.length > 0 && (
          <>
          {/* Rough edge for the rank stickers' torn paper. */}
          <svg width="0" height="0" className="sr-only" aria-hidden="true" focusable="false">
            <filter id="acct-torn" x="-10%" y="-20%" width="120%" height="140%">
              <feTurbulence type="fractalNoise" baseFrequency="0.09" numOctaves="3" seed="7" result="n" />
              <feDisplacementMap in="SourceGraphic" in2="n" scale="5" xChannelSelector="R" yChannelSelector="G" />
            </filter>
          </svg>
          <p className="muted">{t('acct.order')}</p>
          <div className="acct-table">
          <div className="acct-cols" aria-hidden="true">
            <span /><span>{t('acct.colAccount')}</span><span>{t('acct.five')}</span><span>{t('acct.week')}</span><span>{t('acct.colModels')}</span><span />
          </div>
          <ul className="acct-list" aria-label={t('acct.title')}>
            {accounts.map((a) => (
              <AccountRow key={a.id} account={a} rec={quotaEligible(a) ? recs.get(a.id) : undefined} onEdit={() => setEditing(a.id)}
                selection={selection?.[a.provider]} switching={switching} choose={id => void choose(a.provider, id)} />
            ))}
          </ul>
          </div>
          </>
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
      </Page>
      {adding && <AddAccountDialog onClose={() => setAdding(false)} />}
      {editingAccount && <EditAccountDialog account={editingAccount} runsSessions={Boolean(selection?.[editingAccount.provider]?.customized && selection[editingAccount.provider].active === editingAccount.id)} onClose={() => setEditing(null)} />}
    </div>
  );
}
