import { useEffect, useRef, useState } from 'react';
import { Check } from 'lucide-react';
import { ApiError, api } from '../api';
import { useT } from '../i18n';
import { cliPathPlace } from '../lib/apiError';
import { maskEmail } from '../lib/format';
import { useSettings } from '../state/app';
import type { ClaudeLoginStart } from '../types';
import { Button, InlineError } from './common';
import { CopyButton } from './ui';

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/**
 * "Add a Claude account" through Claude Code's own sign-in: the server opens a
 * terminal running `claude auth login` in a fresh CLI home, and this polls until
 * the login appears there. SeeAgents never handles the sign-in itself.
 */
export function ClaudeCliLogin({ onDone, onCancel }: { onDone: () => void; onCancel: () => void }) {
  const { t } = useT();
  const { settings } = useSettings();
  const [start, setStart] = useState<ClaudeLoginStart | null>(null);
  const [email, setEmail] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  // One terminal per dialog, even when React runs this effect twice.
  const started = useRef<Promise<ClaudeLoginStart> | null>(null);
  useEffect(() => {
    let active = true;
    started.current ??= api.startClaudeLogin();
    started.current.then(
      s => { if (active) setStart(s); },
      e => { if (active) setError(t('common.failed', { msg: errorText(e) })); },
    );
    return () => { active = false; };
  }, [t]);

  useEffect(() => {
    if (!start || email !== null || error) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = () => {
      api.pollClaudeLogin(start.id).then(
        s => {
          if (!active) return;
          if (s.status === 'completed') { setEmail(s.email ?? ''); onDone(); }
          else if (s.status === 'by_hand') setError(t('add.claudeCliByHand', { email: maskEmail(s.email ?? '', settings.privacy.mask) }));
          else timer = setTimeout(poll, 2000);
        },
        e => {
          if (!active) return;
          if (e instanceof ApiError && e.message === 'credential_vault_disabled') setError(t('add.claudeCliVault', { setting: t('set.vault') }));
          else if (e instanceof ApiError && e.status === 404) setError(t('common.failed', { msg: errorText(e) }));
          else timer = setTimeout(poll, 4000);
        },
      );
    };
    timer = setTimeout(poll, 2000);
    return () => { active = false; clearTimeout(timer); };
  }, [start, email, error, onDone, t, settings.privacy.mask]);

  const cancel = () => {
    if (start && !email) void api.cancelClaudeLogin(start.id).catch(() => {});
    onCancel();
  };

  if (error) return <InlineError>{error} <button type="button" className="link-btn" onClick={cancel}>{t('common.close')}</button></InlineError>;
  if (email !== null) {
    return (
      <p role="status" className="add-done">
        <Check size={14} aria-hidden="true" />
        {t('add.claudeCliDone', { email: maskEmail(email, settings.privacy.mask) })}{' '}
        <button type="button" className="link-btn" onClick={onCancel}>{t('acct.add')}</button>
      </p>
    );
  }
  if (!start) return <p className="muted small" role="status">{t('common.loading')}</p>;
  return (
    <div className="oauth-wait" role="status">
      <p>
        {!start.cli_found ? t('add.claudeCliMissing', cliPathPlace(t, 'claude')) : start.opened ? t('add.claudeCliOpened') : t('add.claudeCliManual')}
      </p>
      <div className="profile-cmd">
        <code>{start.command}</code>
        <CopyButton text={start.command} label={t('profile.copy')} />
      </div>
      <p className="muted small">{t('add.claudeCliWaiting')}</p>
      <div className="btn-row">
        <Button type="button" onClick={cancel}>{t('common.cancel')}</Button>
      </div>
    </div>
  );
}
