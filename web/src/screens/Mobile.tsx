import { useCallback, useEffect, useRef, useState } from 'react';
import { Check, ChevronLeft, RefreshCw } from 'lucide-react';
import { api } from '../api';
import { ConnectSteps, directStep } from '../components/ConnectSteps';
import { StatusDot } from '../components/ui';
import { useT } from '../i18n';
import { fmtTime } from '../lib/format';
import { pairingError } from '../lib/pairing';
import { APK_URL, opensInApk } from '../lib/phone';
import { useSettings } from '../state/app';
import type { PairingOffer, RemoteStatus } from '../types';

/** What the phone will show, with made-up sessions. The caption says that it is an example. */
function PhonePreview() {
  const { t } = useT();
  return <figure className="connect-preview">
    <div aria-hidden="true">
      <p className="connect-ask"><b>web · Bash</b><code>npm test</code><span><i>{t('approvals.deny')}</i><i className="on">{t('approvals.allow')}</i></span></p>
      {(['needs', 'failed', 'running'] as const).map((status, i) => <p key={status}>
        <StatusDot status={status} /><span><b>{['docs-site', 'api-server', 'seeagents'][i]}</b><small>{t(`status.${status}`)}</small></span>
      </p>)}
    </div>
    <figcaption>{t('connect.example')}</figcaption>
  </figure>;
}

/**
 * "Mobile connect": the three steps on the left, the QR on the right. On Android the page it opens offers
 * the app (APK); the app shares the browser's storage, so it opens already paired.
 */
export function Mobile({ embedded = false }: { embedded?: boolean }) {
  const { settings } = useSettings();
  return settings.labs?.phone === true ? <Connect embedded={embedded} /> : <LabOff embedded={embedded} />;
}

/** Opened by address while the experiment is off. */
function LabOff({ embedded }: { embedded: boolean }) {
  const { t } = useT();
  const Page = embedded ? 'section' : 'main';
  return <div className="app"><Page id={embedded ? undefined : 'main'} className="page connect-page" aria-label={t('mobile.title')}>
    <header className="acct-head">
      <a href="#/" className="icon-btn" aria-label={t('nav.workspace')} title={t('nav.workspace')}><ChevronLeft size={18} aria-hidden="true" /></a>
      <h1>{t('mobile.title')}</h1>
      <span className="connect-tag">{t('mobile.experimental')}</span>
    </header>
    <p>{t('mobile.labOff')} <a href="#/settings?tab=labs">{t('mobile.labOpen')}</a></p>
  </Page></div>;
}

function Connect({ embedded }: { embedded: boolean }) {
  const { t, lang } = useT();
  const { settings } = useSettings();
  const [remote, setRemote] = useState<RemoteStatus | null>(null);
  const [offer, setOffer] = useState<PairingOffer | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [offerError, setOfferError] = useState<string | null>(null);
  const lock = useRef(false);
  /** Whether the first QR was made, by itself or by hand, or phone access was off. */
  const opened = useRef(false);
  const sequence = useRef(0);
  /** The phones there were when the QR was made: another one means it was used. */
  const before = useRef<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [now, setNow] = useState(() => Date.now());

  const newQr = useCallback(() => {
    if (lock.current) return;
    lock.current = true;
    opened.current = true;
    sequence.current++;
    setBusy(true);
    setError(null);
    setOfferError(null);
    api.getRemote().then(r => { before.current = new Set(r.devices.map(d => d.id)); return api.pairPhone(); }).then(o => {
      setOffer(o);
      setRemote(null);
      return api.getRemote().then(status => {
        setRemote(status);
        setError(status.error ?? null);
      }, e => setError(e instanceof Error ? e.message : String(e)));
    }, e => {
      const code = e instanceof Error ? e.message : String(e);
      // Not yet: the QR still comes by itself once the address is open.
      if (code === 'direct_not_ready') opened.current = false;
      setOfferError(code);
    })
      .finally(() => { lock.current = false; setBusy(false); });
  }, []);

  // A fresh QR when the page opens, unless phone access is off: a QR turns it on, also for
  // the phones already paired. The phone list is polled while it is open.
  useEffect(() => {
    let live = true;
    const load = () => {
      if (lock.current) return;
      const seq = ++sequence.current;
      api.getRemote().then(
        r => {
          if (!live || seq !== sequence.current) return;
          setRemote(r); setError(r.error ?? null);
          // Direct access makes its QR once the Tailscale steps are done.
          if (r.enabled && r.direct.on && r.direct.state !== 'ready') return;
          if (!opened.current && r.enabled) newQr();
          opened.current = true;
        },
        e => { if (live && seq === sequence.current) setError(e instanceof Error ? e.message : String(e)); },
      );
    };
    load();
    const timer = setInterval(() => {
      load();
      setNow(Date.now());
    }, 3000);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, [newQr]);

  const expired = offer ? new Date(offer.expires_at).getTime() <= now : false;
  const inactive = offer && remote && (!remote.enabled || remote.offer_expires_at !== offer.expires_at);
  const fresh = offer && !expired && !inactive;
  const off = remote?.enabled === false && !busy;
  const used = Boolean(offer && inactive && remote?.enabled && remote.devices.some(d => !before.current.has(d.id)));
  // Nothing to connect through yet: the first step is the one thing to do.
  const nothing = off && !remote.relay_url && !remote.lan_http;
  const waiting = remote?.enabled && remote.direct.on && remote.direct.state !== 'ready';
  // Connected through the relay or the Wi-Fi: the Tailscale steps are another way, not the next one.
  const otherWay = Boolean(remote?.enabled && !remote.direct.on);
  const qrError = offerError ?? error;
  const clock = (iso: string) => fmtTime(iso, lang, settings.clock);
  const Page = embedded ? 'section' : 'main';
  const change = (r: RemoteStatus) => {
    // An answer still on its way is older than this one.
    sequence.current++;
    setRemote(r);
    setOffer(null);
    setOfferError(null);
    // The next look makes a QR for the new address.
    opened.current = !r.enabled;
  };
  const again = <button type="button" className={off || used ? 'btn btn-primary' : 'btn'} disabled={busy || (!remote && !offer)} onClick={newQr}>
    {!off && !used && <RefreshCw size={14} aria-hidden="true" />} {t(off ? 'mobile.turnOn' : used ? 'mobile.another' : 'mobile.newQr')}
  </button>;
  const example = (nothing || waiting) && !fresh && !used && (!qrError || qrError === 'direct_not_ready');
  const steps = remote && !remote.error && <ConnectSteps remote={remote} done={used} onChange={change} />;

  return (
    <div className="app">
      <Page id={embedded ? undefined : 'main'} className="page connect-page" aria-label={t('mobile.title')}>
        <header className="acct-head">
          <a href="#/" className="icon-btn" aria-label={t('nav.workspace')} title={t('nav.workspace')}>
            <ChevronLeft size={18} aria-hidden="true" />
          </a>
          <h1>{t('mobile.title')}</h1>
          <span className="connect-tag">{t('mobile.experimental')}</span>
        </header>
        <div className="connect-lead">
          <p>{t('connect.lead')}</p>
          <p>{t('direct.readyNote')}</p>
          {settings.privacy.localSessionsOnly && <p>{t('set.localPhonePaused')} · {t('set.localPhoneShared', { n: settings.phoneSessions?.length ?? 0 })}</p>}
        </div>

        <div className={`connect-grid${fresh ? ' has-qr' : ''}`}>
          {otherWay ? <section className="connect-steps" aria-label={t('mobile.stepsLabel')}>
            <h2>{t('connect.step3')}</h2>
            <p>{t('mobile.step1Body')}</p>
            <details>
              <summary>{t('direct.title')}</summary>
              {steps}
            </details>
          </section> : steps || <div />}

          <section className={`connect-panel${used ? ' is-used' : ''}`} aria-label={t('mobile.qrLabel')}>
            {fresh ? <>
              <img src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(offer.qr_svg)}`} alt={t('phone.qrAlt')} width={260} height={260} />
              <p className="connect-warning">{t('mobile.qrWarning')}</p>
              {offer.via === 'lan' && <p>{t('mobile.lanOnly')}</p>}
              <div className="connect-panel-foot">
                <span>{t('phone.expires', { time: clock(offer.expires_at) })}</span>
                {again}
              </div>
              {remote?.direct.on && remote.direct.url && ['ready', 'unconfirmed'].includes(directStep(remote)) && <p className="connect-detail">{remote.direct.url}</p>}
            </> : used ? <>
              <span className="connect-ok" aria-hidden="true"><Check size={26} /></span>
              <h2 role="status">{t('connect.done')}</h2>
              <p>{t('connect.doneBody')}</p>
              {again}
            </> : example ? <>
              <PhonePreview />
              <p>{t(waiting ? 'direct.qrWaits' : 'mobile.start')}</p>
              {nothing && remote.devices.length > 0 && <p>{t('mobile.pairedReturn')}</p>}
            </> : <>
              <p>{off && !qrError ? t('mobile.off') : expired ? t('mobile.expired') : inactive ? t('mobile.inactive') : qrError ? pairingError(t, qrError) : t('common.loading')}</p>
              {!offer && qrError?.startsWith('lan_http_off') && <a className="link-btn" href="#/settings?tab=phone">{t('phone.openSettings')}</a>}
              {!nothing && !waiting && again}
            </>}
            {qrError && offer && <p className="inline-error" role="alert">{pairingError(t, qrError)}</p>}
          </section>
        </div>

        {(fresh || used || (remote?.devices.length ?? 0) > 0) && <section className="connect-after" aria-label={t('connect.after')}>
          <h2>{t('connect.after')}</h2>
          <dl>
            <dt>{t('connect.home')}</dt>
            <dd>
              <p>{t('mobile.step2Iphone')}</p>
              <p>{t('mobile.step2Android')}{opensInApk(offer) && <> {t('mobile.step2Apk')}</>}</p>
              {opensInApk(offer) && <a className="link-btn small" href={APK_URL} target="_blank" rel="noreferrer noopener" onClick={(e) => {
                e.preventDefault();
                api.openUrl(APK_URL).catch(() => window.open(APK_URL, '_blank', 'noopener'));
              }}>
                {t('mobile.apkLink')}
              </a>}
            </dd>
            <dt>{t('connect.push')}</dt>
            <dd><p>{t('mobile.step3Body')}</p></dd>
          </dl>
        </section>}

        <section className="connect-phones" aria-label={t('mobile.phones')}>
          <h2>{t('mobile.phones')}</h2>
          {remote && remote.devices.length > 0 ? (
            <ul>
              {remote.devices.map((d) => (
                <li key={d.id}>
                  <strong>{d.name}</strong>
                  <span>{d.last_seen ? t('phone.lastSeen', { time: clock(d.last_seen) }) : t('phone.neverSeen')}</span>
                  <button type="button" className="btn btn-small" onClick={() => api.removePhone(d.id).then(setRemote, (e: unknown) => setError(e instanceof Error ? e.message : String(e)))}>
                    {t('phone.remove')}
                  </button>
                </li>
              ))}
            </ul>
          ) : (
            <p>{t('mobile.noPhones')}</p>
          )}
        </section>
        <p className="connect-other">{t('mobile.experimentalNote')} <a href="#/settings?tab=phone">{t('mobile.more')}</a></p>
      </Page>
    </div>
  );
}
