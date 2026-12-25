import { useCallback, useEffect, useRef, useState } from 'react';
import { ExternalLink } from 'lucide-react';
import { api, ApiError } from '../api';
import { useT } from '../i18n';
import { errorText } from '../lib/apiError';
import { fmtDuration } from '../lib/format';
import { usePoll } from '../lib/poll';
import { previewLink, previewTarget, typedPort } from '../lib/previews';
import type { PreviewAddress, PreviewOverview, PreviewTicket } from '../types';
import { Button, InlineError, SegmentedControl } from './common';
import { Dialog, Loading } from './ui';

const HOURS = [1, 8, 24] as const;

function useAddressLabel() {
  const { t } = useT();
  return (a: PreviewAddress) => a.kind === 'tailnet' ? 'Tailscale' : t('preview.lan');
}

/** On the computer: open a dev server to paired phones, see what is open, end it.
 * Without `ports` the port is typed by hand. */
export function PreviewPanel({ ports }: { ports?: number[] }) {
  const { t, lang } = useT();
  const label = useAddressLabel();
  const { data, error: pollError, set } = usePoll<PreviewOverview>(api.getPreviews, 5000);
  const [picked, setPicked] = useState(ports?.[0]);
  const [typed, setTyped] = useState('');
  const [hours, setHours] = useState<number>(1);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const port = ports ? (picked && ports.includes(picked) ? picked : ports[0]) : typedPort(typed);
  const run = async (action: () => Promise<PreviewOverview>) => {
    setBusy(true);
    setError(null);
    try { set(await action()); } catch (e) { setError(errorText(t, e)); }
    setBusy(false);
  };
  if (!data) return pollError ? <InlineError>{errorText(t, pollError)}</InlineError> : <Loading />;
  // The one thing to do first; an address can also come later.
  const needs = !data.phone_access ? t('preview.needAccess') : data.phones === 0 ? t('preview.needPhone')
    : data.kinds.length === 0 ? t(data.lan_blocked ? 'preview.lanBlocked' : 'preview.needAddress') : null;
  const ready = data.phone_access && data.phones > 0;
  const already = data.previews.some(p => p.port === port);
  return (
    <div className="preview-panel">
      {needs && <p className="preview-needs" role="status">{needs}</p>}
      <p className="muted small">{t('preview.warn')}</p>
      <form className="preview-form" onSubmit={e => {
        e.preventDefault();
        if (port && ready && !busy) void run(() => api.allowPreview(port, hours));
      }}>
        {ports ? ports.length > 1 ? (
          <select className="input" aria-label={t('preview.port')} value={port ?? undefined} onChange={e => setPicked(Number(e.target.value))}>
            {ports.map(p => <option key={p} value={p}>localhost:{p}</option>)}
          </select>
        ) : <code>localhost:{port}</code> : (
          <input className="input" inputMode="numeric" aria-label={t('preview.port')} placeholder="5173" value={typed} onChange={e => setTyped(e.target.value)} />
        )}
        <SegmentedControl label={t('preview.time')} group="radiogroup" value={hours} onChange={setHours}
          options={HOURS.map(n => ({ value: n as number, label: t('preview.hours', { n }) }))} />
        <Button type="submit" variant="primary" disabled={!port || !ready || busy}>{t(already ? 'preview.renew' : 'preview.allow')}</Button>
      </form>
      {error && <InlineError>{error}</InlineError>}
      {data.previews.length > 0 && <ul className="preview-list" aria-label={t('preview.open')}>
        {data.previews.map(p => (
          <li key={p.port}>
            <div>
              <span><code>localhost:{p.port}</code> · {t('preview.left', { time: fmtDuration((Date.parse(p.ends_at) - Date.now()) / 1000, lang) })}</span>
              <span className="muted small">{p.addresses.length ? p.addresses.map(a => `${label(a)} ${a.address}`).join(' · ') : t('preview.noAddress')}</span>
            </div>
            <Button type="button" small disabled={busy} aria-label={`${t('preview.end')} localhost:${p.port}`} onClick={() => void run(() => api.endPreview(p.port))}>{t('preview.end')}</Button>
          </li>
        ))}
      </ul>}
      <p className="muted small">{t('preview.reach')}</p>
    </div>
  );
}

export function PreviewDialog({ ports, onClose }: { ports: number[]; onClose: () => void }) {
  const { t } = useT();
  return <Dialog title={t('preview.title')} onClose={onClose}><PreviewPanel ports={ports} /></Dialog>;
}

/** A ticket lasts a minute: it is renewed before that, and not shown when older. */
const RENEW_MS = 45_000;

type Opening = { ticket?: PreviewTicket; error?: unknown };

/** On a paired phone: links that open a localhost address of the computer. */
export function PhonePreviewDialog({ url, onClose }: { url: string; onClose: () => void }) {
  const { t } = useT();
  const label = useAddressLabel();
  const target = previewTarget(url);
  const port = target?.port ?? 0;
  const [state, setState] = useState<Opening>({});
  const latest = useRef(0);
  const got = useRef(0);
  const load = useCallback((renew: boolean) => {
    const turn = ++latest.current;
    if (!renew) setState({});
    api.previewTicket(port).then(
      ticket => { if (turn === latest.current) { got.current = Date.now(); setState({ ticket }); } },
      // In the background the network may be gone: asked again when the page is back.
      error => { if (turn === latest.current) { got.current = 0; setState(document.hidden ? {} : { error }); } },
    );
  }, [port]);
  useEffect(() => {
    load(false);
    const timer = setInterval(() => { if (got.current && !document.hidden) load(true); }, RENEW_MS);
    const back = () => { if (!document.hidden) load(Date.now() - got.current < RENEW_MS); };
    document.addEventListener('visibilitychange', back);
    return () => {
      latest.current++;
      clearInterval(timer);
      document.removeEventListener('visibilitychange', back);
    };
  }, [load]);
  const { ticket, error } = state;
  const code = error instanceof ApiError ? error.message : '';
  const again = <div className="btn-row"><Button type="button" onClick={() => load(false)}>{t('common.retry')}</Button></div>;
  return (
    <Dialog title={t('preview.openTitle')} onClose={onClose}>
      <p><code>{url}</code></p>
      {!ticket && !error && <Loading />}
      {ticket && (ticket.addresses.length ? (
        <div className="btn-row">
          {ticket.addresses.map(a => (
            <a key={a.address} className="btn btn-primary" target="_blank" rel="noopener noreferrer"
              href={previewLink(a.address, ticket.ticket, target?.path ?? '/')}
              // Spent by this tap: the next one gets a new ticket.
              onClick={() => { setTimeout(() => load(true)); }}>
              {label(a)}<ExternalLink size={14} aria-hidden="true" />
            </a>
          ))}
        </div>
      ) : <><p role="status">{t('preview.phoneNoAddress')}</p>{again}</>)}
      {error != null && <>
        <p role="alert">{code === 'preview_not_allowed' ? t('preview.phoneNotAllowed', { port })
          : code === 'not_allowed' ? t('preview.phoneOld') : errorText(t, error)}</p>
        {again}
      </>}
      <p className="muted small">{t('preview.reach')}</p>
    </Dialog>
  );
}
