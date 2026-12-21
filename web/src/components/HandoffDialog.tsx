import { useT } from '../i18n';
import { agentNames } from '../lib/conversations';
import type { BoardProvider, BoardSession } from '../types';
import { HandoffFolder } from './HandoffFolder';
import { ConfirmDialog } from './ui';

/** Asked before a conversation goes to another provider, wherever that was started. */
export function HandoffDialog({ session, target, waiting, later = false, busy, onConfirm, onClose }: {
  session: BoardSession;
  target: BoardProvider;
  /** Messages in the queue: they go to the new session as written. */
  waiting: number;
  /** Runs only once the current work and the queue before it are done. */
  later?: boolean;
  busy: boolean;
  onConfirm: () => void;
  onClose: () => void;
}) {
  const { t } = useT();
  const name = agentNames[target];
  return (
    <ConfirmDialog title={t('composer.handoffTitle', { name })} onClose={onClose}
      confirmLabel={t('composer.handoffConfirm')} confirmVariant="primary" busy={busy && !later} busyLabel={t('handover.pending')}
      onConfirm={onConfirm}>
      <p>{t('composer.handoffBody', { name })}</p>
      {later ? <p>{t('composer.handoffLater', { name })}</p>
        : waiting > 0 && <p>{t('composer.handoffWaiting', { name, n: waiting })}</p>}
      <HandoffFolder session={session} />
      <p className="muted small">{t('composer.handoffCost', { name })}</p>
    </ConfirmDialog>
  );
}
