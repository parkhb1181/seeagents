import type { ReactNode } from 'react';
import type { BoardSession } from '../types';
import { ContextRing } from './ContextRing';

export function ComposerFooter({ session, agents, note, model, permissions, compacting }: {
  session: Pick<BoardSession, 'context' | 'tokens'>;
  /** This session's running-agents badge, at the footer's left edge. */
  agents?: ReactNode;
  /** A one-line status ("stopped", "conversation summarised", an error), kept in this
   * row so it never adds height. Errors may wrap; the rest is cut with the full text on hover. */
  note?: { text: string; tone?: 'ok' | 'error' } | null;
  model: ReactNode;
  permissions: ReactNode;
  compacting: boolean;
}) {
  return <div className="composer-foot">
    {agents && <div className="composer-agents">{agents}</div>}
    <span className={`composer-note${note?.tone === 'error' ? ' inline-error' : ''}`} role="status" aria-live="polite" title={note?.text}>{note?.text}</span>
    <div className="composer-model">{model}</div>
    <div className="composer-permissions">{permissions}</div>
    <ContextRing context={session.context} tokens={session.tokens} compacting={compacting} />
  </div>;
}
