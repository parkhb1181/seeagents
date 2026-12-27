import { useState } from 'react';
import { api } from '../api';
import { useT } from '../i18n';
import { errorText } from '../lib/apiError';
import type { RemoteStatus } from '../types';

export const TAILSCALE_DOWNLOAD = 'https://tailscale.com/download';

/**
 * Phones reach this computer directly, through a public address Tailscale gives it. The
 * card shows the one thing left to do; the server looks for it and moves on by itself.
 */
export function DirectAccess({ remote, onChange }: { remote: RemoteStatus; onChange: (r: RemoteStatus) => void }) {
  const { t } = useT();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { on, state, url, approve_url, detail } = remote.direct;

  const run = (action: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    action().catch((e: unknown) => setError(errorText(t, e))).finally(() => setBusy(false));
  };
  const turn = (next: boolean) => run(async () => onChange(await api.setDirect(next)));
  const visit = (page: string) => run(() => api.openUrl(page));

  const step = !on || !remote.enabled ? 'intro'
    : state === 'not_installed' ? 'install'
    : state === 'not_running' ? 'signIn'
    : state === 'needs_approval' ? 'approve'
    : state === 'port_busy' ? 'portBusy'
    : state === 'failed' ? 'failed'
    : state === 'opening' ? 'opening'
    : state === 'ready' ? (remote.direct.confirmed === false ? 'unconfirmed' : 'ready') : 'starting';
  const open = step === 'ready' || step === 'unconfirmed';

  return (
    <section className="card direct-access" aria-label={t('direct.title')}>
      <div className="grow">
        <h2>{t('direct.title')}</h2>
        <div aria-live="polite">
          <p className="muted">{t(`direct.${step}`)}</p>
          {step === 'failed' && detail && <p className="muted small direct-detail">{detail}</p>}
          {open && url && <p className="small direct-detail">{url}</p>}
        </div>
        {(step === 'intro' || step === 'approve' || open) && <p className="muted direct-note">{t(step === 'intro' ? 'direct.introNote' : step === 'approve' ? 'direct.approveNote' : 'direct.readyNote')}</p>}
        {error && <p className="inline-error" role="alert">{error}</p>}
      </div>
      <div className="direct-actions">
        {step === 'intro' && <button type="button" className="btn btn-primary" disabled={busy} onClick={() => turn(true)}>{t('direct.turnOn')}</button>}
        {step === 'install' && <button type="button" className="btn btn-primary" disabled={busy} onClick={() => visit(TAILSCALE_DOWNLOAD)}>{t('direct.installAction')}</button>}
        {step === 'signIn' && <button type="button" className="btn btn-primary" disabled={busy} onClick={() => run(() => api.openTailscale())}>{t('direct.signInAction')}</button>}
        {step === 'approve' && approve_url && <button type="button" className="btn btn-primary" disabled={busy} onClick={() => visit(approve_url)}>{t('direct.approveAction')}</button>}
        {step !== 'intro' && <button type="button" className="btn" disabled={busy} onClick={() => turn(false)}>{t('direct.turnOff')}</button>}
      </div>
    </section>
  );
}
