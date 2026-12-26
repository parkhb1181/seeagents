import { createContext, useContext, useEffect, useState } from 'react';
import { KeyRound, SquareTerminal } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import type { BoardProvider, SessionLogin } from '../types';
import { Button } from './common';
import { CopyButton } from './ui';

/** What a pane's transcript knows to help with a failed sign-in. */
export interface AuthHelp {
  provider: BoardProvider;
  /** The session, where the server can be asked which login it runs on (not on a phone). */
  id?: string;
  /** Fold out the session folder's terminal, when this pane has one. */
  openTerminal?: () => void;
}

export const AuthHelpContext = createContext<AuthHelp | null>(null);

/** Whether a failed turn in this pane can be explained as a failed sign-in. Claude Code also
 * says so in a reply; a reply of Codex only talks about one. */
export const hasAuthNotice = (help: AuthHelp | null): help is AuthHelp => help?.provider === 'claude' || help?.provider === 'codex';

/** `a \`b\` c` with the back-quoted parts as code. */
function WithCode({ text }: { text: string }) {
  return <>{text.split(/`([^`]+)`/).map((part, i) => (i % 2 ? <code key={i}>{part}</code> : part))}</>;
}

/** Undefined while it is not known yet; the CLI's own login when it cannot be found out. */
function useSessionLogin(provider: BoardProvider | undefined, id: string | undefined): SessionLogin | undefined {
  const own: SessionLogin = { login: 'default' };
  const ask = (provider === 'claude' || provider === 'codex') && id !== undefined;
  const [login, setLogin] = useState<SessionLogin>();
  useEffect(() => {
    if (!ask) return;
    let live = true;
    setLogin(undefined);
    api.sessionLogin(provider, id).then(found => { if (live) setLogin(found); }, () => { if (live) setLogin(own); });
    return () => { live = false; };
  }, [ask, provider, id]);
  return ask ? login : own;
}

/**
 * A Claude or Codex turn that failed because the login it ran on expired: say so plainly and
 * how to sign in again to that login (the CLI's own, an account profile's, or the one
 * chosen in Account limits), keeping the raw error underneath.
 * Never signs in by itself. Returns null in other panes.
 */
export function AuthNotice({ raw, blockKey }: { raw: string; blockKey?: string }) {
  const { t } = useT();
  const help = useContext(AuthHelpContext);
  const login = useSessionLogin(help?.provider, help?.id);
  if (!hasAuthNotice(help)) return null;
  const codex = help.provider === 'codex';
  // Nothing to run in a terminal: Accounts is where that login can be replaced.
  const inAccounts = login?.login === 'local' || login?.login === 'saved';
  return (
    <div className="tx-auth" role="note" data-block-key={blockKey}>
      <p className="tx-auth-title">
        <KeyRound size={14} aria-hidden="true" />
        <strong>{t(login?.login !== 'default' ? 'tx.authSessionTitle' : codex ? 'tx.authCodexTitle' : 'tx.authExpiredTitle')}</strong>
      </p>
      {login?.login === 'default' && <p className="tx-auth-body"><WithCode text={t(codex ? 'tx.authCodexBody' : 'tx.authExpiredBody')} /></p>}
      {inAccounts && <>
        <p className="tx-auth-body">{t(login.login === 'local' ? 'tx.authLocalBody' : 'tx.authSavedBody', {
          accounts: t('acct.title'), add: t('acct.add'), browser: t('add.oauthTitle'),
          use: t('gpt.use'), restore: t('gpt.restore', { provider: codex ? 'Codex' : 'Claude' }),
          provider: codex ? 'Codex' : 'Claude',
        })}</p>
        <a className="link-btn small" href="#/accounts">{t('limit.otherAccount')}</a>
      </>}
      {login?.login === 'profile' && <>
        <p className="tx-auth-body">{t('tx.authProfileBody')}</p>
        <div className="profile-cmd">
          <code>{login.login_command}</code>
          <CopyButton text={login.login_command} label={t('profile.copy')} />
        </div>
      </>}
      {help.openTerminal && login && !inAccounts && (
        <Button type="button" small onClick={help.openTerminal}>
          <SquareTerminal size={14} aria-hidden="true" />
          {t('tx.authOpenTerminal')}
        </Button>
      )}
      <p className="tx-auth-raw muted small">
        <span className="sr-only">{t('tx.authRawError')}: </span>
        {raw}
      </p>
    </div>
  );
}
