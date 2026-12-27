import { useState, type ReactNode } from 'react';
import { Check } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { errorText } from '../lib/apiError';
import type { RemoteStatus } from '../types';

export const TAILSCALE_DOWNLOAD = 'https://tailscale.com/download';

type Step = 'intro' | 'install' | 'signIn' | 'approve' | 'portBusy' | 'failed' | 'opening' | 'starting' | 'unconfirmed' | 'ready';

export function directStep(remote: RemoteStatus): Step {
  const { on, state, confirmed } = remote.direct;
  if (!on || !remote.enabled) return 'intro';
  switch (state) {
    case 'not_installed': return 'install';
    case 'not_running': return 'signIn';
    case 'needs_approval': return 'approve';
    case 'port_busy': return 'portBusy';
    case 'failed': return 'failed';
    case 'opening': return 'opening';
    case 'ready': return confirmed === false ? 'unconfirmed' : 'ready';
    default: return 'starting';
  }
}

/** Which of the three steps each state belongs to. */
const AT: Record<Step, 1 | 2 | 3> = {
  intro: 1, starting: 1, install: 1, signIn: 1, approve: 2, portBusy: 2, failed: 2, opening: 2, unconfirmed: 3, ready: 3,
};
/** States that end by themselves, after the person or Tailscale has done something. */
const WAITS: Step[] = ['starting', 'install', 'signIn', 'approve', 'portBusy', 'failed', 'opening'];

/**
 * The way to a phone that reaches this computer directly, through a public address Tailscale
 * gives it. Only the current step has text and a button; the server looks for the rest and
 * moves on by itself.
 */
export function ConnectSteps({ remote, done, onChange }: {
  remote: RemoteStatus;
  /** A phone was just connected: nothing is left to do. */
  done: boolean;
  onChange: (r: RemoteStatus) => void;
}) {
  const { t } = useT();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { approve_url, detail } = remote.direct;
  const step = directStep(remote);
  const at = done ? 4 : AT[step];

  const run = (action: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    action().catch((e: unknown) => setError(errorText(t, e))).finally(() => setBusy(false));
  };
  const turn = (next: boolean) => run(async () => onChange(await api.setDirect(next)));
  const visit = (page: string) => run(() => api.openUrl(page));
  const button = (label: string, action: () => void): ReactNode =>
    <button type="button" className="btn btn-primary" disabled={busy} onClick={action}>{label}</button>;

  const body = <>
    <div aria-live="polite">
      {WAITS.includes(step) && <p className="connect-state"><span className="connect-pulse" aria-hidden="true" />{t(step === 'approve' ? 'connect.waitApprove' : step === 'install' || step === 'signIn' ? 'connect.waitTailscale' : 'connect.checking')}</p>}
      <p>{t(`direct.${step}`)}</p>
      {step === 'failed' && detail && <p className="connect-detail">{detail}</p>}
    </div>
    {(step === 'intro' || step === 'approve') && <p>{t(step === 'intro' ? 'direct.introNote' : 'direct.approveNote')}</p>}
    {step === 'intro' && button(t('direct.turnOn'), () => turn(true))}
    {step === 'install' && button(t('direct.installAction'), () => visit(TAILSCALE_DOWNLOAD))}
    {step === 'signIn' && button(t('direct.signInAction'), () => run(() => api.openTailscale()))}
    {step === 'approve' && approve_url && button(t('direct.approveAction'), () => visit(approve_url))}
    {error && <p className="inline-error" role="alert">{error}</p>}
  </>;

  return <section className="connect-steps" aria-label={t('mobile.stepsLabel')}>
    <ol>
      {([1, 2, 3] as const).map(n => {
        const state = n < at ? 'done' : n === at ? 'now' : 'later';
        return <li key={n} className={`connect-step is-${state}`} aria-current={state === 'now' ? 'step' : undefined}>
          <span className="connect-no" aria-hidden="true">{state === 'done' ? <Check size={15} /> : n}</span>
          <div>
            <h2>{t(`connect.step${n}`)}{state === 'done' && <span className="sr-only"> · {t('status.done')}</span>}</h2>
            {state === 'now' && body}
          </div>
        </li>;
      })}
    </ol>
    {step !== 'intro' && <button type="button" className="link-btn small" disabled={busy} onClick={() => turn(false)}>{t('direct.turnOff')}</button>}
  </section>;
}
