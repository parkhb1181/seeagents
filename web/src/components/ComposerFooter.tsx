import type { ReactNode } from 'react';
import type { BoardSession } from '../types';
import { ContextRing } from './ContextRing';

export function ComposerFooter({ session, agents, note, model, permissions, compacting }: {
  session: Pick<BoardSession, 'context' | 'tokens'>;
  /** This session's running-agents badge, at the footer's left edge. */
  agents?: ReactNode;
  /** A one-line status (e.g. "conversation summarised"), kept in this row so it never adds height. */
  note?: ReactNode;
  model: ReactNode;
  permissions: ReactNode;
  compacting: boolean;
}) {
  return <div className="composer-foot">
    {agents && <div className="composer-agents">{agents}</div>}
    {note && <span className="composer-note" role="status" title={typeof note === 'string' ? note : undefined}>{note}</span>}
    <div className="composer-model">{model}</div>
    <div className="composer-permissions">{permissions}</div>
    <ContextRing context={session.context} tokens={session.tokens} compacting={compacting} />
  </div>;
}
