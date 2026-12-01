import { useEffect, useState, type FormEvent } from 'react';
import { Check, ChevronRight, ExternalLink, Globe, Monitor, Trash2 } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { accountName } from '../lib/format';
import { useData, useSettings } from '../state/app';
import type { OAuthSessionView, ProviderKind, PublicAccount } from '../types';
import { Dialog, ProviderMark, Switch } from './ui';

const PROVIDERS: { id: ProviderKind; name: string }[] = [
  { id: 'codex', name: 'Codex' },
  { id: 'claude', name: 'Claude' },
  { id: 'antigravity', name: 'Antigravity' },
];

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** Shared "Detect local logins" action (onboarding, add-account dialog). */
export function useDiscover() {
  const { t, lang } = useT();
  const { settings } = useSettings();
  const { dashboard } = useData();
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ tone: 'ok' | 'error'; text: string } | null>(null);
  const run = () => {
    setBusy(true);
    setResult(null);
    api
      .discoverLocal(lang, settings.credentialVault)
      .then(
        (r) => {
          dashboard.set(r.dashboard);
          setResult({
            tone: 'ok',
            text: r.added + r.updated === 0 ? t('add.discoverNone') : t('add.discoverResult', { added: r.added, updated: r.updated }),
          });
        },
        (e: unknown) => setResult({ tone: 'error', text: t('common.failed', { msg: errorText(e) }) }),
      )
      .finally(() => setBusy(false));
  };
  return { busy, result, run };
}

export function AddAccountDialog({ onClose }: { onClose: () => void }) {
  const { t } = useT();
  const { dashboard } = useData();
  const discover = useDiscover();
  const [oauth, setOauth] = useState<OAuthSessionView | null>(null);
  const [code, setCode] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [manual, setManual] = useState({ provider: 'codex' as ProviderKind, label: '', plan: '' });
  const [manualOpen, setManualOpen] = useState(false);

  // Poll the sign-in until the provider calls back (or the user pastes a code).
  useEffect(() => {
    if (!oauth || oauth.status !== 'waiting') return;
    const id = setInterval(() => {
      api.pollOAuth(oauth.id).then(setOauth, () => {});
    }, 1500);
    return () => clearInterval(id);
  }, [oauth]);

  const refreshDashboard = dashboard.refresh;
  useEffect(() => {
    if (oauth?.status === 'completed') refreshDashboard();
  }, [oauth?.status, refreshDashboard]);

  const start = (provider: ProviderKind) => {
    setError(null);
    setBusy(true);
    api
      .startOAuth(provider)
      .then(
        (view) => {
          setOauth(view);
          api.openOAuthInBrowser(view.id).catch(() => {});
        },
        (e: unknown) => setError(t('common.failed', { msg: errorText(e) })),
      )
      .finally(() => setBusy(false));
  };

  const submitCode = (e: FormEvent) => {
    e.preventDefault();
    if (!oauth || !code.trim()) return;
    setBusy(true);
    api
      .submitOAuthCode(oauth.id, code.trim())
      .then(
        () => setOauth({ ...oauth, status: 'completed' }),
        (err: unknown) => setError(t('common.failed', { msg: errorText(err) })),
      )
      .finally(() => setBusy(false));
  };

  const submitManual = (e: FormEvent) => {
    e.preventDefault();
    if (!manual.label.trim()) return;
    setBusy(true);
    setError(null);
    api
      .createManualAccount({
        provider: manual.provider,
        label: manual.label.trim(),
        plan: manual.plan.trim() || undefined,
        billing: {
          renewal_day: null,
          next_renewal_date: null,
          monthly_cost: null,
          currency: null,
          plan_name: manual.plan.trim() || null,
          auto_renew: true,
        },
        manual_banked_resets: [],
      })
      .then(
        () => {
          dashboard.refresh();
          onClose();
        },
        (err: unknown) => setError(t('common.failed', { msg: errorText(err) })),
      )
      .finally(() => setBusy(false));
  };

  return (
    <Dialog title={t('add.title')} onClose={onClose}>
      <section className="form-section add-section">
        <div className="add-row">
          <button type="button" className="btn btn-primary" disabled={discover.busy} onClick={discover.run}>
            <Monitor size={15} aria-hidden="true" />
            {discover.busy ? t('common.loading') : t('onboard.detect')}
          </button>
          <span className="muted small">{t('add.discoverBody')}</span>
        </div>
        <p className={discover.result?.tone === 'error' ? 'inline-error' : 'muted small'} role="status">
          {discover.result?.text}
        </p>
      </section>

      <section className="form-section add-section">
        <h3 className="add-h">
          <Globe size={14} aria-hidden="true" />
          {t('add.oauthTitle')}
          <span className="muted small">{t('add.oauthBody')}</span>
        </h3>
        {!oauth && (
          <div className="btn-row">
            {PROVIDERS.map((p) => (
              <button key={p.id} type="button" className="btn" disabled={busy} onClick={() => start(p.id)}>
                <ProviderMark provider={p.id} size={14} />
                {p.name}
              </button>
            ))}
          </div>
        )}
        {oauth?.status === 'waiting' && (
          <div className="oauth-wait" role="status">
            <p>{t('add.oauthWaiting')}</p>
            <div className="btn-row">
              <button type="button" className="btn" onClick={() => api.openOAuthInBrowser(oauth.id).catch(() => {})}>
                <ExternalLink size={14} aria-hidden="true" />
                {t('add.oauthOpen')}
              </button>
              <button type="button" className="btn" onClick={() => setOauth(null)}>
                {t('common.cancel')}
              </button>
            </div>
            {oauth.workflow === 'manual_code' && (
              <form className="inline-form" onSubmit={submitCode}>
                <label>
                  <span>{t('add.oauthCode')}</span>
                  <input value={code} onChange={(e) => setCode(e.target.value)} autoComplete="off" spellCheck={false} />
                </label>
                <button type="submit" className="btn btn-primary" disabled={busy || !code.trim()}>
                  {t('add.oauthSubmit')}
                </button>
              </form>
            )}
          </div>
        )}
        {oauth?.status === 'completed' && (
          <p role="status" className="add-done">
            <Check size={14} aria-hidden="true" />
            {t('add.oauthDone')}
          </p>
        )}
        {oauth?.status === 'failed' && (
          <p className="inline-error" role="alert">
            {t('common.failed', { msg: oauth.error ?? '' })}{' '}
            <button type="button" className="link-btn" onClick={() => setOauth(null)}>
              {t('common.retry')}
            </button>
          </p>
        )}
      </section>

      <section className="form-section add-section">
        <h3 className="add-h">
          <button type="button" className="add-fold" aria-expanded={manualOpen} aria-controls="add-manual" onClick={() => setManualOpen((v) => !v)}>
            <ChevronRight size={14} aria-hidden="true" />
            {t('add.manualTitle')}
          </button>
        </h3>
        {manualOpen && (
          <form id="add-manual" className="grid-form" onSubmit={submitManual}>
            <label>
              <span>{t('add.provider')}</span>
              <select value={manual.provider} onChange={(e) => setManual({ ...manual, provider: e.target.value as ProviderKind })}>
                {PROVIDERS.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </select>
            </label>
            <label>
              <span>{t('add.label')}</span>
              <input value={manual.label} onChange={(e) => setManual({ ...manual, label: e.target.value })} required />
            </label>
            <label>
              <span>{t('add.plan')}</span>
              <input value={manual.plan} onChange={(e) => setManual({ ...manual, plan: e.target.value })} />
            </label>
            <button type="submit" className="btn" disabled={busy || !manual.label.trim()}>
              {t('add.manualSubmit')}
            </button>
          </form>
        )}
      </section>
      {error && (
        <p className="inline-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

export function EditAccountDialog({ account, onClose }: { account: PublicAccount; onClose: () => void }) {
  const { t } = useT();
  const { dashboard } = useData();
  const [label, setLabel] = useState(account.label);
  const [plan, setPlan] = useState(account.plan ?? '');
  const [enabled, setEnabled] = useState(account.enabled);
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const done = () => {
    dashboard.refresh();
    onClose();
  };
  const fail = (e: unknown) => {
    setError(t('common.failed', { msg: errorText(e) }));
    setBusy(false);
  };
  const save = (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    api.patchAccount(account.id, { label: label.trim(), plan: plan.trim(), enabled }).then(done, fail);
  };
  const remove = () => {
    setBusy(true);
    api.deleteAccount(account.id).then(done, fail);
  };

  return (
    <Dialog title={t('edit.title', { name: accountName(account) })} onClose={onClose}>
      <form className="grid-form" onSubmit={save}>
        <label>
          <span>{t('add.label')}</span>
          <input value={label} onChange={(e) => setLabel(e.target.value)} required />
        </label>
        <label>
          <span>{t('add.plan')}</span>
          <input value={plan} onChange={(e) => setPlan(e.target.value)} />
        </label>
        <div className="form-row">
          <div>
            <span>{t('edit.enabled')}</span>
            <span className="muted small">{t('edit.enabledHelp')}</span>
          </div>
          <Switch checked={enabled} onChange={setEnabled} label={t('edit.enabled')} />
        </div>
        {error && (
          <p className="inline-error" role="alert">
            {error}
          </p>
        )}
        <div className="dialog-actions">
          {confirming ? (
            <>
              <span className="inline-error">{t('edit.removeConfirm')}</span>
              <button type="button" className="btn btn-danger" disabled={busy} onClick={remove}>
                {t('edit.removeYes')}
              </button>
              <button type="button" className="btn" onClick={() => setConfirming(false)}>
                {t('common.cancel')}
              </button>
            </>
          ) : (
            <>
              <button type="button" className="btn btn-danger-quiet" onClick={() => setConfirming(true)}>
                <Trash2 size={14} aria-hidden="true" />
                {t('edit.remove')}
              </button>
              <span className="grow" />
              <button type="button" className="btn" onClick={onClose}>
                {t('common.cancel')}
              </button>
              <button type="submit" className="btn btn-primary" disabled={busy || !label.trim()}>
                {t('common.save')}
              </button>
            </>
          )}
        </div>
      </form>
    </Dialog>
  );
}
