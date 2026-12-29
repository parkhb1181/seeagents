import { Download, LoaderCircle } from 'lucide-react';
import { useT } from '../i18n';
import { useAppUpdate } from '../lib/appUpdate';
import { Button, IconButton } from './common';
import { ConfirmDialog } from './ui';

type AppUpdateState = ReturnType<typeof useAppUpdate>;

/** Asked before a restart that would stop sessions at work or close terminals. */
export function UpdateConfirm({ state }: { state: AppUpdateState }) {
  const { t } = useT();
  const { update, asking, install, cancel } = state;
  if (!update || asking === null) return null;
  return (
    <ConfirmDialog title={t('set.updateConfirm')} confirmVariant="primary" confirmLabel={t('set.updateRestart')} onConfirm={install} onClose={cancel}>
      <p>{t('set.updateConfirmBody', { v: update.version, n: asking.sessions, m: asking.terminals })}</p>
    </ConfirmDialog>
  );
}

/** "Restart to update" at the bottom of the sidebar, once a new version is downloaded. */
export function UpdateButton({ compact = false }: { compact?: boolean }) {
  const { t } = useT();
  const state = useAppUpdate();
  const { update, start } = state;
  if (!update) return null;
  const installing = update.phase === 'installing';
  const label = t(installing ? 'set.updateInstalling' : 'set.updateRestart');
  const tip = installing ? label : t(update.phase === 'failed' ? 'set.updateFailed' : 'set.updateReady', { v: update.version });
  const icon = installing ? <LoaderCircle size={15} className="spin" aria-hidden="true" /> : <Download size={15} aria-hidden="true" />;
  return (
    <>
      {compact
        ? <IconButton label={update.phase === 'failed' ? `${tip} ${label}` : `${label} · ${update.version}`} disabled={installing} onClick={start}>{icon}</IconButton>
        : <>
            <Button type="button" variant="primary" className="foot-update" title={tip} disabled={installing} onClick={start}>
              {icon}{label}
            </Button>
            {update.phase === 'failed' && <p className="foot-update-note" role="alert">{tip}</p>}
          </>}
      <UpdateConfirm state={state} />
    </>
  );
}
