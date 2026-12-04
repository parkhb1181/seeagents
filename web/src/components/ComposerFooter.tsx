import type { ReactNode } from 'react';
import type { BoardSession } from '../types';
import { ContextRing } from './ContextRing';

export function ComposerFooter({ session, model, permissions, compacting }: {
  session: Pick<BoardSession, 'context' | 'tokens'>;
  model: ReactNode;
  permissions: ReactNode;
  compacting: boolean;
}) {
  return <div className="composer-foot">
    <div className="composer-model">{model}</div>
    <div className="composer-permissions">{permissions}</div>
    <ContextRing context={session.context} tokens={session.tokens} compacting={compacting} />
  </div>;
}
