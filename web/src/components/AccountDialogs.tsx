import { InlineError, Button } from './common';
import { useEffect, useRef, useState, type FormEvent } from 'react';
import { Check, ChevronRight, ExternalLink, Globe, Monitor, Trash2 } from 'lucide-react';
import { ApiError, api } from '../api';
import { useT } from '../i18n';
import { errorText } from '../lib/apiError';
import { accountName, maskEmails } from '../lib/format';
import { useDashboard, useSettings } from '../state/app';
import type { OAuthSessionView, ProviderKind, PublicAccount } from '../types';
import { Dialog, ProviderMark, Switch } from './ui';
import { ClaudeCliLogin } from './ClaudeCliLogin';

const PROVIDERS: { id: ProviderKind; name: string }[] = [
  { id: 'codex', name: 'Codex' },
  { id: 'claude', name: 'Claude' },
  { id: 'antigravity', name: 'Antigravity' },
];

/** The app a local login belongs to. */
const APPS: Record<ProviderKind, string> = { codex: 'Codex', claude: 'Claude Code', antigravity: 'Antigravity' };

/** Shared "Detect local logins" action (onboarding, add-account dialog). The text can have several lines. */
export function useDiscover() {
  const { t, lang } = useT();
  const { settings } = useSettings();
  const dashboard = useDashboard();
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ tone: 'ok' | 'error'; text: string } | null>(null);
  const lock = useRef(false);
  const run = () => {
    if (lock.current) return;
    lock.current = true;
    setBusy(true);
    setResult(null);
    api
      .discoverLocal(lang, settings.credentialVault)
      .then(
        (r) => {
          dashboard.set(r.dashboard);
          const read = r.added + r.updated;
          const lines = [
            r.unsaved ? t('add.discoverUnsaved', { n: r.unsaved }) : '',
            read ? t('add.discoverResult', { added: r.added, updated: r.updated }) : '',
            r.known ? t('add.discoverKnown', { n: r.known }) : '',
            ...r.skipped.map(s => t(`add.skipped.${s.reason}`, { app: APPS[s.provider], n: s.count, add: t('acct.add'), browser: t('add.oauthTitle') })),
          ].filter(Boolean);
          setResult({
            tone: r.unsaved || (r.skipped.length && !read) ? 'error' : 'ok',
            text: lines.join('\n') || t('add.discoverNone'),
          });
        },
        (e: unknown) => setResult({ tone: 'error', text: t('common.failed', { msg: errorText(t, e) }) }),
      )
      .finally(() => { lock.current = false; setBusy(false); });
  };
  return { busy, result, run };
}

const OAUTH_ID_KEY = 'seeagents.oauth.pending';
function rememberOAuth(id: string | null) {
  try {
    // Only an opaque session ID; never store the code or auth URL.
    if (id) sessionStorage.setItem(OAUTH_ID_KEY, id);
    else sessionStorage.removeItem(OAUTH_ID_KEY);
  } catch { /* Private browsing can disable storage. */ }
}

export function AddAccountDialog({ onClose }: { onClose: () => void }) {
  const { t } = useT();
  const dashboard = useDashboard();
  const discover = useDiscover();
  const [oauth, setOauth] = useState<OAuthSessionView | null>(null);
  const [code, setCode] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const lock = useRef(false);
  const [manual, setManual] = useState({ provider: 'codex' as ProviderKind, label: '', plan: '' });
  const [manualOpen, setManualOpen] = useState(false);
  const [pollError, setPollError] = useState<string | null>(null);
  const [claudeCli, setClaudeCli] = useState(false);
  useEffect(() => {
    let id: string | null = null;
    try { id = sessionStorage.getItem(OAUTH_ID_KEY); } catch { /* no storage */ }
    if (!id) return;
    let active = true;
    lock.current = true;
    setBusy(true);
    api.pollOAuth(id).then(
      view => { if (active) setOauth(view); },
      e => {
        if (!active) return;
        if (e instanceof ApiError && e.status === 404) rememberOAuth(null);
        else setPollError(errorText(t, e));
      },
    ).finally(() => { if (active) { lock.current = false; setBusy(false); } });
    return () => { active = false; lock.current = false; };
  }, []);
  useEffect(() => {
    if (oauth) rememberOAuth(oauth.status === 'waiting' ? oauth.id : null);
  }, [oauth?.id, oauth?.status]);

  // Poll the sign-in until the provider calls back (or the user pastes a code).
  useEffect(() => {
    if (!oauth || oauth.status !== 'waiting') return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = () => {
      api.pollOAuth(oauth.id).then(
        view => { if (active) { setOauth(view); setPollError(null); } },
        e => {
          if (!active) return;
          if (e instanceof ApiError && e.status === 404) setOauth({ ...oauth, status: 'failed', error: errorText(t, e) });
          else setPollError(errorText(t, e));
        },
      ).finally(() => { if (active) timer = setTimeout(poll, 1500); });
    };
    timer = setTimeout(poll, 1500);
    return () => { active = false; clearTimeout(timer); };
  }, [oauth?.id, oauth?.status, t]);

  const refreshDashboard = dashboard.refresh;
  useEffect(() => {
    if (oauth?.status === 'completed') refreshDashboard();
  }, [oauth?.status, refreshDashboard]);

  const openBrowser = (id: string) => api.openOAuthInBrowser(id).catch(e => setError(t('common.failed', { msg: errorText(t, e) })));
  const start = (provider: ProviderKind) => {
    if (lock.current) return;
    lock.current = true;
    setError(null);
    setPollError(null);
    setBusy(true);
    api
      .startOAuth(provider)
      .then(
        (view) => {
          setOauth(view);
          return openBrowser(view.id);
        },
        (e: unknown) => setError(t('common.failed', { msg: errorText(t, e) })),
      )
      .finally(() => { lock.current = false; setBusy(false); });
  };

  const submitCode = (e: FormEvent) => {
    e.preventDefault();
    if (!oauth || !code.trim() || lock.current) return;
    lock.current = true;
    setError(null);
    setBusy(true);
    api
      .submitOAuthCode(oauth.id, code.trim())
      .then(
        () => { setCode(''); setOauth({ ...oauth, status: 'completed' }); },
        (err: unknown) => setError(t('common.failed', { msg: errorText(t, err) })),
      )
      .finally(() => { lock.current = false; setBusy(false); });
  };

  const submitManual = (e: FormEvent) => {
    e.preventDefault();
    if (!manual.label.trim() || lock.current) return;
    lock.current = true;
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
        (err: unknown) => setError(t('common.failed', { msg: errorText(t, err) })),
      )
      .finally(() => { lock.current = false; setBusy(false); });
  };

  return (
    <Dialog title={t('add.title')} onClose={onClose}>
      <section className="form-section add-section">
        <div className="add-row">
          <Button type="button" variant="primary" disabled={discover.busy} onClick={discover.run}>
            <Monitor size={15} aria-hidden="true" />
            {discover.busy ? t('common.loading') : t('onboard.detect')}
          </Button>
          <span className="muted small">{t('add.discoverBody')}</span>
        </div>
        <p className={discover.result?.tone === 'error' ? 'inline-error' : 'muted small'} style={{ whiteSpace: 'pre-line' }} role="status">
          {discover.result?.text}
        </p>
      </section>

      <section className="form-section add-section">
        <h3 className="add-h">
          <Globe size={14} aria-hidden="true" />
          {t('add.oauthTitle')}
          <span className="muted small">{t('add.oauthBody')}</span>
        </h3>
        {!oauth && !claudeCli && (
          <div className="btn-row">
            {/* Antigravity is read through the official `agy` CLI, not our own Google sign-in. */}
            {PROVIDERS.filter((p) => p.id !== 'antigravity').map((p) => (
              <Button key={p.id} type="button" disabled={busy} onClick={() => (p.id === 'claude' ? setClaudeCli(true) : start(p.id))}>
                <ProviderMark provider={p.id} size={14} />
                {p.name}
              </Button>
            ))}
          </div>
        )}
        {claudeCli && <ClaudeCliLogin onDone={refreshDashboard} onCancel={() => setClaudeCli(false)} />}
        <p className="muted small add-agy">
          <ProviderMark provider="antigravity" size={14} />
          {t('add.agyHint', { detect: t('onboard.detect') })}
        </p>
        {oauth?.status === 'waiting' && (
          <div className="oauth-wait" role="status">
            <p>{t('add.oauthWaiting')}</p>
            <div className="btn-row">
              <Button type="button" disabled={busy} onClick={() => { setError(null); void openBrowser(oauth.id); }}>
                <ExternalLink size={14} aria-hidden="true" />
                {t('add.oauthOpen')}
              </Button>
              <Button type="button" disabled={busy} onClick={onClose}>
                {t('common.close')}
              </Button>
            </div>
            {oauth.workflow === 'manual_code' && (
              <form className="inline-form" onSubmit={submitCode}>
                <label>
                  <span>{t('add.oauthCode')}</span>
                  <input value={code} onChange={(e) => setCode(e.target.value)} autoComplete="off" spellCheck={false} />
                </label>
                <Button type="submit" variant="primary" disabled={busy || !code.trim()}>
                  {t('add.oauthSubmit')}
                </Button>
              </form>
            )}
          </div>
        )}
        {oauth?.status === 'completed' && (
          <p role="status" className="add-done">
            <Check size={14} aria-hidden="true" />
            {t('add.oauthDone')} <button type="button" className="link-btn" onClick={() => { rememberOAuth(null); setOauth(null); setCode(''); setError(null); setPollError(null); }}>{t('acct.add')}</button>
          </p>
        )}
        {oauth?.status === 'failed' && (
          <InlineError>
            {t('common.failed', { msg: oauth.error ?? '' })}{' '}
            <button type="button" className="link-btn" disabled={busy} onClick={() => { rememberOAuth(null); setOauth(null); setCode(''); setError(null); setPollError(null); }}>
              {t('common.retry')}
            </button>
          </InlineError>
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
            <Button type="submit" disabled={busy || !manual.label.trim()}>
              {t('add.manualSubmit')}
            </Button>
          </form>
        )}
      </section>
      {(error || pollError) && (
        <InlineError>
          {error ?? t('common.failed', { msg: pollError ?? '' })}
        </InlineError>
      )}
    </Dialog>
  );
}

/** `runsSessions`: the account sessions started here run on; without it they use the CLI's own login. */
export function EditAccountDialog({ account, runsSessions = false, onClose }: { account: PublicAccount; runsSessions?: boolean; onClose: () => void }) {
  const { t } = useT();
  const dashboard = useDashboard();
  const { settings } = useSettings();
  const [label, setLabel] = useState<string | null>(null);
  const savedLabel = (label ?? account.label).trim();
  const displayLabel = maskEmails(account.label, settings.privacy.mask);
  const [plan, setPlan] = useState(account.plan ?? '');
  const [enabled, setEnabled] = useState(account.enabled);
  const [confirming, setConfirming] = useState(false);
  const removeTrigger = useRef<HTMLButtonElement>(null);
  const removeCancel = useRef<HTMLButtonElement>(null);
  useEffect(() => { if (confirming) removeCancel.current?.focus(); }, [confirming]);
  const [busy, setBusy] = useState(false);
  const lock = useRef(false);
  const [error, setError] = useState<string | null>(null);

  const done = () => {
    dashboard.refresh();
    onClose();
  };
  const fail = (e: unknown) => {
    setError(t('common.failed', { msg: errorText(t, e) }));
    lock.current = false;
    setBusy(false);
  };
  const save = (e: FormEvent) => {
    e.preventDefault();
    if (lock.current) return;
    lock.current = true;
    setError(null);
    setBusy(true);
    api.patchAccount(account.id, { label: savedLabel, plan: plan.trim(), enabled }).then(done, fail);
  };
  const remove = () => {
    if (lock.current) return;
    lock.current = true;
    setError(null);
    setBusy(true);
    api.deleteAccount(account.id).then(done, fail);
  };

  return (
    <Dialog title={t('edit.title', { name: maskEmails(accountName(account), settings.privacy.mask) })} onClose={onClose}>
      <form className="grid-form" onSubmit={save}>
        <label>
          <span>{t('add.label')}</span>
          <input value={label ?? (displayLabel === account.label ? account.label : '')} placeholder={displayLabel} onChange={(e) => setLabel(e.target.value)} required={label !== null || !account.label} />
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
          <InlineError>
            {error}
          </InlineError>
        )}
        <div className="dialog-actions">
          {confirming ? (
            <>
              <InlineError as="span" announce={false}>{t(runsSessions ? 'edit.removeSelected' : 'edit.removeConfirm')}</InlineError>
              <Button type="button" variant="danger" disabled={busy} onClick={remove}>
                {t('edit.removeYes')}
              </Button>
              <Button type="button" ref={removeCancel} onClick={() => {
                setConfirming(false);
                requestAnimationFrame(() => removeTrigger.current?.focus());
              }}>
                {t('common.cancel')}
              </Button>
            </>
          ) : (
            <>
              <Button type="button" variant="danger-quiet" ref={removeTrigger} onClick={() => setConfirming(true)}>
                <Trash2 size={14} aria-hidden="true" />
                {t('edit.remove')}
              </Button>
              <span className="grow" />
              <Button type="button" onClick={onClose}>
                {t('common.cancel')}
              </Button>
              <Button type="submit" variant="primary" disabled={busy || !savedLabel}>
                {t('common.save')}
              </Button>
            </>
          )}
        </div>
      </form>
    </Dialog>
  );
}
