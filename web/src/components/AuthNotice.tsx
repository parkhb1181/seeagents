import { createContext, useContext } from 'react';
import { KeyRound, SquareTerminal } from 'lucide-react';
import { useT } from '../i18n';
import type { BoardProvider } from '../types';
import { Button } from './common';

/** What a pane's transcript knows to help with a failed sign-in. */
export interface AuthHelp {
  provider: BoardProvider;
  /** Fold out the session folder's terminal, when this pane has one. */
  openTerminal?: () => void;
}

export const AuthHelpContext = createContext<AuthHelp | null>(null);

/** `a \`b\` c` with the back-quoted parts as code. */
function WithCode({ text }: { text: string }) {
  return <>{text.split(/`([^`]+)`/).map((part, i) => (i % 2 ? <code key={i}>{part}</code> : part))}</>;
}

/**
 * A Claude turn that failed because Claude Code's login on this computer expired:
 * say so plainly and how to sign in again, keeping the raw error underneath.
 * Never signs in by itself. Returns null outside a Claude pane.
 */
export function AuthNotice({ raw, blockKey }: { raw: string; blockKey?: string }) {
  const { t } = useT();
  const help = useContext(AuthHelpContext);
  if (help?.provider !== 'claude') return null;
  return (
    <div className="tx-auth" role="note" data-block-key={blockKey}>
      <p className="tx-auth-title">
        <KeyRound size={14} aria-hidden="true" />
        <strong>{t('tx.authExpiredTitle')}</strong>
      </p>
      <p className="tx-auth-body"><WithCode text={t('tx.authExpiredBody')} /></p>
      {help.openTerminal && (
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
