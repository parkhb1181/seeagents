import type { ReactNode } from 'react';
import type { BoardSession } from '../types';
import { ContextRing } from './ContextRing';

export function ComposerFooter({ session, agents, model, permissions, compacting }: {
  session: Pick<BoardSession, 'context' | 'tokens'>;
  /** This session's running-agents badge, at the footer's left edge. */
  agents?: ReactNode;
  model: ReactNode;
  permissions: ReactNode;
  compacting: boolean;
}) {
  return <div className="composer-foot">
    {agents && <div className="composer-agents">{agents}</div>}
    <div className="composer-model">{model}</div>
    <div className="composer-permissions">{permissions}</div>
    <ContextRing context={session.context} tokens={session.tokens} compacting={compacting} />
  </div>;
}
