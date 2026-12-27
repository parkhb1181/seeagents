import { useCallback, useEffect, useRef, useState } from 'react';
import { RefreshCw, Smartphone } from 'lucide-react';
import { api } from '../api';
import { DirectAccess } from '../components/DirectAccess';
import { useT } from '../i18n';
import { fmtTime } from '../lib/format';
import { pairingError } from '../lib/pairing';
import { APK_URL, opensInApk } from '../lib/phone';
import { useSettings } from '../state/app';
import type { PairingOffer, RemoteStatus } from '../types';


/**
 * "Mobile connect": one QR that pairs the phone. On Android the page it opens offers
 * the app (APK); the app shares the browser's storage, so it opens already paired.
 */
export function Mobile() {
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
  // Nothing to connect through yet: direct access above is the one thing to turn on.
  const nothing = off && !remote.relay_url && !remote.lan_http;
  const waiting = remote?.enabled && remote.direct.on && remote.direct.state !== 'ready';
  const qrError = offerError ?? error;
  const clock = (iso: string) => fmtTime(iso, lang, settings.clock);

  return (
    <div className="app">
      <main id="main" className="page mobile-page">
        <a href="#/" className="back-link">
          {t('nav.back')}
        </a>
        <header className="page-head">
          <div>
            <div className="mobile-title"><h1>{t('mobile.title')}</h1><span className="tag">{t('mobile.experimental')}</span></div>
            <p className="muted">{t('mobile.subtitle')}</p>
            <p className="muted small">{t('mobile.experimentalNote')}</p>
            {settings.privacy.localSessionsOnly && <p className="muted small">{t('set.localPhonePaused')} · {t('set.localPhoneShared', { n: settings.phoneSessions?.length ?? 0 })}</p>}
          </div>
        </header>

        {remote && !remote.error && <DirectAccess remote={remote} onChange={(r) => {
          // An answer still on its way is older than this one.
          sequence.current++;
          setRemote(r);
          setOffer(null);
          setOfferError(null);
          // The next look makes a QR for the new address.
          opened.current = !r.enabled;
        }} />}

        <div className="mobile-grid">
          <section className="card mobile-qr" aria-label={t('mobile.qrLabel')}>
            {fresh ? (
              <img src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(offer.qr_svg)}`} alt={t('phone.qrAlt')} width={260} height={260} />
            ) : (
              <div className="mobile-qr-empty">
                <p>{waiting && !fresh && (!qrError || qrError === 'direct_not_ready') ? t('direct.qrWaits') : nothing && !qrError ? <>{t('mobile.start')}{remote.devices.length > 0 && <> {t('mobile.pairedReturn')}</>}</> : off && !qrError ? t('mobile.off') : used ? <span role="status">{t('mobile.used')}</span> : expired ? t('mobile.expired') : inactive ? t('mobile.inactive') : qrError ? pairingError(t, qrError) : t('common.loading')}</p>
                {!offer && qrError?.startsWith('lan_http_off') && <a className="link-btn" href="#/settings?tab=phone">{t('phone.openSettings')}</a>}
              </div>
            )}
            <div className="mobile-qr-foot">
              <span className="muted small">{fresh ? t('phone.expires', { time: clock(offer.expires_at) }) : ''}</span>
              {!nothing && !waiting && <button type="button" className={off || used ? 'btn btn-primary' : 'btn'} disabled={busy || (!remote && !offer)} onClick={newQr}>
                <RefreshCw size={14} aria-hidden="true" /> {t(off ? 'mobile.turnOn' : used ? 'mobile.another' : 'mobile.newQr')}
              </button>}
            </div>
            {qrError && offer && <p className="inline-error" role="alert">{pairingError(t, qrError)}</p>}
            {fresh && <p className="muted">{t('mobile.qrWarning')}</p>}
            {offer?.via === 'lan' && <p className="muted small">{t('mobile.lanOnly')}</p>}
          </section>

          <section className="mobile-steps" aria-label={t('mobile.stepsLabel')}>
            <ol>
              <li>
                <h2>{t('mobile.step1')}</h2>
                <p className="muted">{t('mobile.step1Body')}</p>
              </li>
              <li>
                <h2>{t('mobile.step2')}</h2>
                <p className="muted">{t('mobile.step2Android')}{opensInApk(offer) && <> {t('mobile.step2Apk')}</>}</p>
                <p className="muted">{t('mobile.step2Iphone')}</p>
                {opensInApk(offer) && <a className="link-btn small" href={APK_URL} target="_blank" rel="noreferrer noopener" onClick={(e) => {
                  e.preventDefault();
                  api.openUrl(APK_URL).catch(() => window.open(APK_URL, '_blank', 'noopener'));
                }}>
                  {t('mobile.apkLink')}
                </a>}
              </li>
              <li>
                <h2>{t('mobile.step3')}</h2>
                <p className="muted">{t('mobile.step3Body')}</p>
              </li>
            </ol>
          </section>
        </div>

        <section aria-label={t('mobile.phones')}>
          <h2>{t('mobile.phones')}</h2>
          {remote && remote.devices.length > 0 ? (
            <ul className="mobile-phones">
              {remote.devices.map((d) => (
                <li key={d.id} className="card">
                  <Smartphone size={18} aria-hidden="true" />
                  <span className="grow">
                    <strong>{d.name}</strong>
                    <span className="muted small"> · {d.last_seen ? t('phone.lastSeen', { time: clock(d.last_seen) }) : t('phone.neverSeen')}</span>
                  </span>
                  <button type="button" className="btn" onClick={() => api.removePhone(d.id).then(setRemote, (e: unknown) => setError(e instanceof Error ? e.message : String(e)))}>
                    {t('phone.remove')}
                  </button>
                </li>
              ))}
            </ul>
          ) : (
            <p className="muted">{t('mobile.noPhones')}</p>
          )}
          <p className="muted small">
            <a href="#/settings?tab=phone">{t('mobile.more')}</a>
          </p>
        </section>
      </main>
    </div>
  );
}
