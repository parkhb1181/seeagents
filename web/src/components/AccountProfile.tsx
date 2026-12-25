import { InlineError, Button } from './common';
import { useCallback, useEffect, useState } from 'react';
import { KeyRound, RefreshCw } from 'lucide-react';
import { api } from '../api';
import { phoneMode } from '../lib/phone';
import { useT, type TFn } from '../i18n';
import { quotaEligible, accountName, maskEmail, maskEmails } from '../lib/format';
import { useDashboard, useSettings } from '../state/app';
import type { AccountProfile, BoardProvider, PublicAccount, DashboardResponse } from '../types';
import { CopyButton } from './ui';

// One list for every screen that asks (accounts, new session, limit banner).
let cache: AccountProfile[] | null = null;
let inflight: Promise<AccountProfile[]> | null = null;
let requestVersion = 0;
const listeners = new Set<(p: AccountProfile[]) => void>();

function publish(list: AccountProfile[]) {
  cache = list;
  listeners.forEach((l) => l(list));
}

/** Load the profiles again (after a sign-in, say). */
export function reloadProfiles(force = false): Promise<AccountProfile[]> {
  if (inflight && !force) return inflight;
  const version = ++requestVersion;
  inflight = api
    .getProfiles()
    .then((list) => {
      if (version === requestVersion) publish(list);
      return list;
    })
    .finally(() => {
      if (version === requestVersion) inflight = null;
    });
  return inflight;
}

export function useProfiles(): AccountProfile[] | null {
  const [list, setList] = useState(cache);
  useEffect(() => {
    if (phoneMode()) return;
    listeners.add(setList);
    let active = true;
    let retry: ReturnType<typeof setTimeout>;
    const load = () => {
      reloadProfiles().catch(() => {
        if (active && cache === null) retry = setTimeout(load, 5000);
      });
    };
    load();
    return () => {
      active = false;
      clearTimeout(retry);
      listeners.delete(setList);
    };
  }, []);
  return list;
}

/** Accounts of `provider` whose profile is signed in, best recommendation first.
 *  `reconnect`: a session on it would run on the saved login, which was refused. */
type ReadyAccount = PublicAccount & { profileRank?: number; reconnect?: boolean };

export function profileError(t: TFn, message: string) {
  return message === 'credential_vault_disabled' ? t('add.claudeCliVault', { setting: t('set.vault') }) : message;
}

export function useReadyAccounts(provider: BoardProvider): ReadyAccount[] | undefined {
  const profiles = useProfiles();
  const dashboard = useDashboard();
  if (phoneMode()) return [];
  if (provider === 'claude' && (profiles === null || dashboard.loading)) return undefined;
  return readyAccounts(provider, profiles, dashboard.data);
}

export function readyAccounts(provider: BoardProvider, profiles: AccountProfile[] | null, dash: DashboardResponse | null | undefined): ReadyAccount[] {
  if (provider !== 'claude' || !profiles || !dash) return [];
  const ready = new Map(profiles.filter((p) => p.state === 'ready').map((p) => [p.account_id, p]));
  const rank = new Map(dash.recommendations.map((r) => [r.account_id, r.rank]));
  return dash.accounts
    .filter((a) => a.provider === provider && a.enabled && ready.has(a.id))
    .map((a) => {
      const reconnect = !!a.needs_reconnect && !!ready.get(a.id)?.uses_saved_login;
      return { ...a, reconnect, profileRank: quotaEligible(a) && !reconnect ? rank.get(a.id) : undefined };
    })
    .sort((a, b) => (a.profileRank ?? Infinity) - (b.profileRank ?? Infinity));
}

export function selectedAccount(ready: ReadyAccount[], picked: string | null): string {
  return picked === '' || ready.some((a) => a.id === picked) ? picked ?? '' : ready.find((a) => a.profileRank !== undefined)?.id ?? '';
}

/**
 * The account's own CLI home in its details: set it up, sign in to it once with the
 * provider's own login (a command the user runs), then new sessions can start on it.
 */
export function ProfileSection({ account }: { account: PublicAccount }) {
  const { t } = useT();
  const { settings } = useSettings();
  const profiles = useProfiles();
  const profile = profiles?.find((p) => p.account_id === account.id);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = useCallback((job: () => Promise<AccountProfile | void>) => {
    setBusy(true);
    setError(null);
    job()
      .then((profile) => {
        if (profile) publish([...(cache ?? []).filter(p => p.account_id !== profile.account_id), profile]);
        return reloadProfiles(true);
      })
      .catch((e: unknown) => setError(e instanceof Error ? e.message : String(e)))
      .finally(() => setBusy(false));
  }, []);
  if (!profile || profile.state === 'unsupported') {
    return !profile ? null : <p className="muted small">{t(account.provider === 'claude' ? 'profile.emailRequired' : 'profile.unsupported')}</p>;
  }
  const state = profile.state;
  return (
    <div className="profile-box">
      <p className="profile-head">
        <KeyRound size={13} aria-hidden="true" />
        <span>{t('profile.title')}</span>
        <span className={`profile-state profile-${state}`}>{state === 'credential_vault_disabled' ? profileError(t, state) : t(`profile.state.${state}`)}</span>
      </p>
      {state === 'none' && (
        <>
          <p className="muted small">{t('profile.explain')}</p>
          <Button type="button" small disabled={busy} onClick={() => run(() => api.createProfile(account.id))}>
            {t('profile.create')}
          </Button>
        </>
      )}
      {(state === 'needs_login' || state === 'mismatch') && profile.login_command && (
        <>
          <p className="muted small">
            {state === 'mismatch'
              ? t('profile.mismatch', { email: maskEmail(profile.login_email, settings.privacy.mask) })
              : t('profile.loginHint')}
          </p>
          {state === 'mismatch' && <Button type="button" small disabled={busy} onClick={() => run(() => api.createProfile(account.id))}>{t('profile.create')}</Button>}
          <div className="profile-cmd">
            <code>{profile.login_command}</code>
            <CopyButton text={profile.login_command} label={t('profile.copy')} />
          </div>
          <Button type="button" small disabled={busy} onClick={() => run(() => Promise.resolve())}>
            <RefreshCw size={13} aria-hidden="true" className={busy ? 'spin' : undefined} /> {t('profile.check')}
          </Button>
        </>
      )}
      {state === 'ready' && (
        <p className="muted small">{t('profile.readyHint', { name: maskEmails(accountName(account), settings.privacy.mask) })}</p>
      )}
      {state !== 'none' && (
        <details className="profile-more">
          <summary>{t('profile.manage')}</summary>
          <Button type="button" small disabled={busy} onClick={() => run(() => Promise.resolve())}>{t('profile.check')}</Button>
          {profile.logout_command && (
            <div className="profile-cmd">
              <code>{profile.logout_command}</code>
              <CopyButton text={profile.logout_command} label={t('profile.copy')} />
            </div>
          )}
        </details>
      )}
      {error && <InlineError className="small">{error}</InlineError>}
    </div>
  );
}

/** The account a new session runs on: the default login, or a ready profile (top pick first). */
export function AccountField({
  ready,
  value,
  onChange,
}: {
  ready: ReadyAccount[];
  value: string;
  onChange: (id: string) => void;
}) {
  const { t } = useT();
  const { settings } = useSettings();
  if (ready.length === 0) return null;
  return (
    <label className="field">
      <span>{t('profile.account')}</span>
      <select
        className="input"
        value={value}
        onChange={(e) => {
          onChange(e.target.value);
        }}
      >
        {ready.map((a, i) => (
          <option key={a.id} value={a.id}>
            {maskEmails(accountName(a), settings.privacy.mask)}
            {i === 0 && a.profileRank !== undefined ? ` · ${t('profile.topPick')}` : ''}
            {a.reconnect ? ` · ${t('gpt.reconnect')}` : ''}
          </option>
        ))}
        <option value="">{t('profile.defaultLogin')}</option>
      </select>
    </label>
  );
}
