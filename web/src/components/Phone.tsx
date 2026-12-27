import { MoreHorizontal } from 'lucide-react';
import { Button, IconButton, InlineError } from './common';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useT } from '../i18n';
import { APK_HOST, APK_URL, enablePush, forgetCreds, isPhoneOrigin, loadCreds, pair, pairingFromHash, subscribe, workerHosts, readHosts, switchHost, hostLabel, pushWanted } from '../lib/phone';
import { errorText } from '../lib/apiError';
import { phonePairingError } from '../lib/pairing';
import { useBoard } from '../state/app';
import { clearPhoneSnapshots } from '../lib/phoneCache';
import { ConfirmDialog, Mark, StateCard } from './ui';
import { CHANGED } from './Approvals';
import { NOTICES } from './NoticesBar';

const APK_DISMISSED = 'seeagents.apkDismissed';
const IN_APP = 'seeagents.inApp';

/**
 * Inside the Android app (a Trusted Web Activity) rather than a browser tab: the app opens
 * the page with an `android-app://` referrer, remembered for the rest of the visit.
 */
function inApp(): boolean {
  if (document.referrer.startsWith('android-app://')) sessionStorage.setItem(IN_APP, '1');
  return sessionStorage.getItem(IN_APP) === '1' || window.matchMedia('(display-mode: standalone)').matches;
}

/**
 * On a phone origin, the app needs a pairing first: opened from the QR it pairs,
 * otherwise it explains where to find the QR. On the desktop it is transparent.
 */
export function PhoneGate({ children }: { children: ReactNode }) {
  // Opening a new QR link while the app is already open only changes the hash.
  useEffect(() => {
    if (!isPhoneOrigin()) return;
    const onHash = () => {
      if (pairingFromHash(location.hash)) location.reload();
    };
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);
  if (!isPhoneOrigin()) return <>{children}</>;
  const offer = pairingFromHash(location.hash);
  if (offer) return <PairScreen offer={offer} replacing={loadCreds()} />;
  if (!loadCreds()) return <Unpaired />;
  return (
    <>
      <HostSwitcher />
      <PhoneBridge />
      {children}
    </>
  );
}

function PairScreen({
  offer,
  replacing,
}: {
  offer: NonNullable<ReturnType<typeof pairingFromHash>>;
  replacing: ReturnType<typeof loadCreds>;
}) {
  const { t } = useT();
  const [error, setError] = useState<Error | null>(null);
  // Already paired: a link alone never switches this phone to another computer.
  const [confirmed, setConfirmed] = useState(replacing === null);
  const started = useRef(false);
  useEffect(() => {
    if (!confirmed || started.current) return;
    started.current = true;
    pair(offer.secret, offer.desktop, offer.relay).then(
      () => {
        // Drop the one-time secret from the address bar and history, then start the app.
        history.replaceState(null, '', '/');
        location.reload();
      },
      (e: unknown) => setError(e instanceof Error ? e : new Error(String(e))),
    );
  }, [offer, confirmed]);
  if (!confirmed) {
    return (
      <div className="phone-gate">
        <Mark size={48} />
        <StateCard title={t('phoneApp.replaceTitle')} body={t('phoneApp.replaceBody')} />
        <div className="btn-row">
          <Button
            type="button"
            onClick={() => {
              history.replaceState(null, '', '/');
              location.reload();
            }}
          >
            {t('common.cancel')}
          </Button>
          <Button type="button" variant="primary" onClick={() => setConfirmed(true)}>
            {t('phoneApp.replaceOk')}
          </Button>
        </div>
      </div>
    );
  }
  return (
    <div className="phone-gate">
      <Mark size={48} />
      {error ? (
        <StateCard tone="error" title={t('phoneApp.pairFailed')} body={phonePairingError(t, error)} />
      ) : (
        <StateCard title={t('phoneApp.pairing')} body={t('phoneApp.pairingBody')} />
      )}
    </div>
  );
}

function Unpaired() {
  const { t } = useT();
  return (
    <div className="phone-gate">
      <Mark size={48} />
      <StateCard title={t('phoneApp.unpaired')} body={t('phoneApp.unpairedBody')} />
    </div>
  );
}

export function HostSwitcher() {
  const { t } = useT();
  const { hosts, active } = readHosts();
  const creds = loadCreds();
  const selected = creds?.desktop ?? active;
  const [asking, setAsking] = useState(false);
  const [more, setMore] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const restart = () => {
    history.replaceState(null, '', '/');
    location.reload();
  };
  // Only here: the computer keeps the phone in its own list until it is removed there.
  const forget = () => {
    setBusy(true);
    setError(null);
    forgetCreds().then(restart, (e: unknown) => {
      setBusy(false);
      setError(errorText(t, e));
    });
  };
  return (
    <div className="phone-banner phone-hosts">
      <label htmlFor="phone-host" className="sr-only">{t('phoneApp.host')}</label>
      <select id="phone-host" className="input" value={selected ?? ''} onChange={(e) => {
        void switchHost(e.target.value).then(restart);
      }}>
        {hosts.map((h) => <option key={h.desktop} value={h.desktop}>{hostLabel(h)}</option>)}
      </select>
      {creds && <IconButton label={t('phoneApp.hostMenu')} aria-expanded={more} onClick={() => setMore(v => !v)}>
        <MoreHorizontal size={18} aria-hidden="true" />
      </IconButton>}
      {creds && more && <Button type="button" variant="danger-quiet" onClick={() => { setMore(false); setError(null); setAsking(true); }}>{t('phoneApp.removeHost')}</Button>}
      {creds && asking && <ConfirmDialog title={t('phoneApp.removeHostTitle', { name: hostLabel(creds) })} busy={busy}
        confirmLabel={t('worktrees.remove')} onConfirm={forget} onClose={() => setAsking(false)}>
        <p>{t('phoneApp.removeHostBody')}</p>
        {error && <InlineError>{error}</InlineError>}
      </ConfirmDialog>}
    </div>
  );
}

/** Live events → refresh; push and service worker on secure origins. */
function PhoneBridge() {
  const { t } = useT();
  const board = useBoard();
  const translate = useRef(t);
  translate.current = t;
  const refresh = useRef(board.refresh);
  refresh.current = board.refresh;
  const [pushFailed, setPushFailed] = useState(false);
  const [push, setPush] = useState<'off' | 'on' | 'unsupported'>(() =>
    typeof Notification === 'undefined' || !window.isSecureContext || loadCreds()?.via === 'lan'
      ? 'unsupported'
      : Notification.permission === 'granted'
        ? 'on'
        : 'off',
  );
  const [lost, setLost] = useState(false);
  const [apkDismissed, setApkDismissed] = useState(() => localStorage.getItem(APK_DISMISSED) === '1');

  useEffect(() => {
    if (window.isSecureContext && 'serviceWorker' in navigator) {
      navigator.serviceWorker.register('/sw.js').catch(() => {});
    }
    const creds = loadCreds();
    if (creds) void workerHosts(readHosts().hosts);
    // Already allowed: register again on every start, so a new pairing or a subscription
    // the push service dropped does not leave the phone silently without pushes.
    if (pushWanted()) {
      enablePush().then((ok) => !ok && setPush('off'), () => setPush('off'));
    }
  }, []);
  useEffect(() => {
    const creds = loadCreds();
    let pending: ReturnType<typeof setTimeout> | undefined;
    const scheduleRefresh = () => {
      if (pending || document.hidden) return;
      pending = setTimeout(() => { pending = undefined; refresh.current(); }, 350);
    };
    // Approval mutations and remote board/notice bursts share one refresh.
    window.addEventListener(CHANGED, scheduleRefresh);
    let opened = false;
    const stop = subscribe((e) => {
      if (e.type === 'live') {
        window.dispatchEvent(new CustomEvent('seeagents:phone-live', { detail: e.data }));
        return;
      }
      if (!document.hidden) scheduleRefresh();
      if (e.type === 'notice') {
        window.dispatchEvent(new Event(NOTICES));
        // Relay notifications arrive via Web Push. A LAN notification, where the
        // browser permits it, obeys the same server-side rules instead of notifying
        // for every notice (including those kept silent by quiet hours).
        const wanted = (e.data as { push?: unknown[] } | null)?.push;
        if (creds?.via === 'lan' && wanted?.length && document.hidden &&
          typeof Notification !== 'undefined' && Notification.permission === 'granted') {
          try { new Notification('SeeAgents', { body: translate.current('phoneApp.noticeBody'), tag: 'seeagents' }); } catch { /* unsupported */ }
        }
      }
    }, () => {
      if (opened) scheduleRefresh();
      opened = true;
      window.dispatchEvent(new Event('seeagents:phone-live-ready'));
    },
    () => window.dispatchEvent(new Event('seeagents:phone-live-lost')));
    return () => {
      stop();
      clearTimeout(pending);
      window.removeEventListener(CHANGED, scheduleRefresh);
    };
  }, []);

  // A revoked phone gets 401s: forget the pairing so the next load asks for a QR.
  useEffect(() => {
    if (board.error && [401, 404].includes((board.error as { status?: number }).status ?? 0)) { clearPhoneSnapshots(); setLost(true); }
  }, [board.error]);

  if (lost) {
    return (
      <div className="phone-banner" role="alert">
        {t('phoneApp.revoked')}{' '}
        <button
          type="button"
          className="link-btn"
          onClick={() => {
            void forgetCreds().then(() => location.reload());
          }}
        >
          {t('phoneApp.forget')}
        </button>
      </div>
    );
  }
  if (!inApp() && /Android/i.test(navigator.userAgent) && !apkDismissed && location.host === APK_HOST) {
    // Opened in the phone's browser (from the QR): offer the app. It runs in the same
    // browser and shares this page's storage, so it opens already paired. It only opens
    // the relay it was built for: over Wi-Fi or another relay it would not be paired.
    return (
      <div className="phone-banner phone-push-offer">
        {t('phoneApp.installApp')}{' '}
        <a className="link-btn" href={APK_URL} rel="noreferrer noopener">
          {t('phoneApp.installAction')}
        </a>{' '}
        <button
          type="button"
          className="link-btn"
          aria-label={t('common.close')}
          onClick={() => {
            localStorage.setItem(APK_DISMISSED, '1');
            setApkDismissed(true);
          }}
        >
          ✕
        </button>
      </div>
    );
  }
  if (push !== 'off') return null;
  return (
    <div className="phone-banner phone-push-offer" role="status">
      {t(pushFailed ? 'phoneApp.pushFailed' : 'phoneApp.pushOffer')}{' '}
      <button type="button" className="link-btn" onClick={() => enablePush().then((ok) => { setPush(ok ? 'on' : 'off'); setPushFailed(!ok); }, () => { setPush('off'); setPushFailed(true); })}>
        {t(pushFailed ? 'phoneApp.pushRetry' : 'phoneApp.pushOn')}
      </button>
    </div>
  );
}

export { CHANGED, ApprovalsBar, QuestionForm } from './Approvals';
export { NoticesBar, initialPhoneNotices, unreadNotices } from './NoticesBar';
