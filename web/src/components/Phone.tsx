import { useEffect, useRef, useState, type ReactNode } from 'react';
import { api, ApiError } from '../api';
import { useT } from '../i18n';
import { APK_URL, enablePush, forgetCreds, isPhoneOrigin, loadCreds, pair, pairingFromHash, subscribe, workerHosts, readHosts, switchHost, hostLabel, phoneStorageKey } from '../lib/phone';
import { useBoard } from '../state/app';
import { answersComplete, buildAnswers, canAllowAlways, type Picks, type Typed } from '../lib/approvals';
import type { Approval, ApprovalQuestion, Notice, NoticesPage, PaneRef } from '../types';
import { ChevronDown } from 'lucide-react';
import { Mark, StateCard, StatusDot } from './ui';
import { dateFormat } from '../lib/format';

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

/** Fired whenever the desktop says something changed (board, approvals). */
export const CHANGED = 'seeagents:changed';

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
  const [error, setError] = useState<string | null>(null);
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
      (e: unknown) => setError(e instanceof Error ? e.message : String(e)),
    );
  }, [offer, confirmed]);
  if (!confirmed) {
    return (
      <div className="phone-gate">
        <Mark size={48} />
        <StateCard title={t('phoneApp.replaceTitle')} body={t('phoneApp.replaceBody')} />
        <div className="btn-row">
          <button
            type="button"
            className="btn"
            onClick={() => {
              history.replaceState(null, '', '/');
              location.reload();
            }}
          >
            {t('common.cancel')}
          </button>
          <button type="button" className="btn btn-primary" onClick={() => setConfirmed(true)}>
            {t('phoneApp.replaceOk')}
          </button>
        </div>
      </div>
    );
  }
  return (
    <div className="phone-gate">
      <Mark size={48} />
      {error ? (
        <StateCard tone="error" title={t('phoneApp.pairFailed')} body={t('phoneApp.pairFailedBody', { msg: error })} />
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
  const selected = loadCreds()?.desktop ?? active;
  return (
    <div className="phone-banner phone-hosts">
      <label htmlFor="phone-host">{t('phoneApp.host')}</label>
      <select id="phone-host" className="input" value={selected ?? ''} onChange={(e) => {
        void switchHost(e.target.value).then(() => {
          history.replaceState(null, '', '/');
          location.reload();
        });
      }}>
        {hosts.map((h) => <option key={h.desktop} value={h.desktop}>{hostLabel(h)}</option>)}
      </select>
    </div>
  );
}

/** Live events → refresh; push and service worker on secure origins. */
function PhoneBridge() {
  const { t } = useT();
  const board = useBoard();
  const refresh = useRef(board.refresh);
  refresh.current = board.refresh;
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
    if (creds && creds.via !== 'lan' && typeof Notification !== 'undefined' && Notification.permission === 'granted') {
      enablePush().then((ok) => !ok && setPush('off'), () => setPush('off'));
    }
  }, []);
  useEffect(() => {
    const creds = loadCreds();
    const stop = subscribe((e) => {
      if (e.type === 'live') {
        window.dispatchEvent(new CustomEvent('seeagents:phone-live', { detail: e.data }));
        return;
      }
      refresh.current();
      window.dispatchEvent(new Event(CHANGED));
      if (e.type === 'notice') {
        window.dispatchEvent(new Event(NOTICES));
        // Relay notifications arrive via Web Push. A LAN notification, where the
        // browser permits it, obeys the same server-side rules instead of notifying
        // for every notice (including those kept silent by quiet hours).
        const wanted = (e.data as { push?: unknown[] } | null)?.push;
        if (creds?.via === 'lan' && wanted?.length && document.hidden &&
          typeof Notification !== 'undefined' && Notification.permission === 'granted') {
          try { new Notification('SeeAgents', { body: t('phoneApp.noticeBody'), tag: 'seeagents' }); } catch { /* unsupported */ }
        }
      }
    }, () => window.dispatchEvent(new Event('seeagents:phone-live-ready')));
    return stop;
  }, [t]);

  // A revoked phone gets 401s: forget the pairing so the next load asks for a QR.
  useEffect(() => {
    if (board.error && [401, 404].includes((board.error as { status?: number }).status ?? 0)) setLost(true);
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
  if (!inApp() && /Android/i.test(navigator.userAgent) && !apkDismissed) {
    // Opened in the phone's browser (from the QR): offer the app. It runs in the same
    // browser and shares this page's storage, so it opens already paired.
    return (
      <div className="phone-banner">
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
    <div className="phone-banner">
      {t('phoneApp.pushOffer')}{' '}
      <button type="button" className="link-btn" onClick={() => enablePush().then((ok) => setPush(ok ? 'on' : 'unsupported'), () => setPush('unsupported'))}>
        {t('phoneApp.pushOn')}
      </button>
    </div>
  );
}

/**
 * Permission requests waiting for an answer, with Allow / Deny (desktop and phone).
 * `skip`: asks a pane already shows (owned sessions open on the desktop).
 */
export function ApprovalsBar({ skip, initial }: { skip?: (a: Approval) => boolean; initial?: Approval[] } = {}) {
  const { t } = useT();
  const [list, setList] = useState<Approval[]>(initial ?? []);
  const busy = useRef(new Set<string>());
  const answered = useRef(new Set<string>());
  const [blocked, setBlocked] = useState<Set<string>>(() => new Set());
  const [failed, setFailed] = useState<Set<string>>(() => new Set());
  useEffect(() => {
    let live = true;
    const load = () => api.getApprovals().then((a) => live && setList(a.filter(item => !answered.current.has(item.id))), () => {});
    if (initial === undefined) load();
    const timer = setInterval(load, isPhoneOrigin() ? 15_000 : 3000);
    window.addEventListener(CHANGED, load);
    return () => {
      live = false;
      clearInterval(timer);
      window.removeEventListener(CHANGED, load);
    };
  }, []);
  const shown = skip ? list.filter((a) => !skip(a)) : list;
  const missingFailure = [...failed].some(id => !shown.some(a => a.id === id));
  if (shown.length === 0 && !missingFailure) return null;
  // An answer that does not reach the computer must not look sent: the card stays and
  // says so. One quiet retry covers a dropped request on a flaky mobile network.
  const answer = (id: string, decision: 'allow' | 'deny' | 'allow_always', answers?: Record<string, string>) => {
    if (busy.current.has(id) || answered.current.has(id)) return;
    busy.current.add(id);
    setBlocked(new Set(busy.current));
    setFailed(prev => { const next = new Set(prev); next.delete(id); return next; });
    // 404: already answered (a retry after a lost reply) or expired — nothing left to send.
    const send = () =>
      api.answerApproval(id, decision, answers).then(
        () => undefined,
        async (e: unknown) => {
          if (e instanceof ApiError && e.status === 404 && !(await api.getApprovals()).some(a => a.id === id)) return;
          throw e;
        },
      );
    send()
      .catch((e: unknown) => {
        // A confirmed failed delivery cannot become a success on a later 404.
        if (e instanceof ApiError && e.status === 502) throw e;
        return new Promise((r) => setTimeout(r, 800)).then(send);
      })
      .then(
        () => { answered.current.add(id); setList((l) => l.filter((a) => a.id !== id)); },
        () => setFailed(prev => new Set(prev).add(id)),
      )
      .finally(() => { busy.current.delete(id); setBlocked(new Set(busy.current)); });
  };
  return (
    <section className="approvals" aria-label={t('approvals.title')}>
      {missingFailure && <div className="approval-error" role="alert">{t('approvals.failed')} <button type="button" className="link-btn" onClick={() => setFailed(prev => new Set([...prev].filter(id => shown.some(a => a.id === id))))}>{t('common.close')}</button></div>}
      {shown.map((a) => (
        <div key={a.id} className="approval">
          <div className="approval-text">
            <span className="approval-title">
              {a.project ? `${a.project} · ` : ''}
              {a.questions ? t('approvals.asks') : t('approvals.wants', { tool: a.tool })}
            </span>
            {!a.questions && <pre className="approval-detail">{a.detail}</pre>}
            {failed.has(a.id) && (
              <span className="approval-error" role="alert">
                {t('approvals.failed')}
              </span>
            )}
          </div>
          {a.questions ? (
            <QuestionForm
              questions={a.questions}
              busy={blocked.has(a.id)}
              onSend={(answers) => answer(a.id, 'allow', answers)}
              onSkip={() => answer(a.id, 'deny')}
            />
          ) : (
            <div className="approval-actions">
              <button type="button" className="btn btn-danger-quiet" disabled={blocked.has(a.id)} onClick={() => answer(a.id, 'deny')}>
                {t('approvals.deny')}
              </button>
              {canAllowAlways(a) && (
                <button type="button" className="btn" disabled={blocked.has(a.id)} onClick={() => answer(a.id, 'allow_always')}>
                  {t('approvals.allowAlways')}
                </button>
              )}
              <button type="button" className="btn btn-primary" disabled={blocked.has(a.id)} onClick={() => answer(a.id, 'allow')}>
                {t('approvals.allow')}
              </button>
            </div>
          )}
        </div>
      ))}
    </section>
  );
}

/**
 * Choices of an agent's question as buttons (and a text field where it takes typed
 * answers); sends once every question has an answer.
 */
export function QuestionForm({
  questions,
  busy,
  onSend,
  onSkip,
}: {
  questions: ApprovalQuestion[];
  busy: boolean;
  onSend: (answers: Record<string, string>) => void;
  onSkip: () => void;
}) {
  const { t } = useT();
  const [picked, setPicked] = useState<Picks>({});
  const [typed, setTyped] = useState<Typed>({});
  const toggle = (q: ApprovalQuestion, label: string) =>
    setPicked((p) => {
      const now = p[q.question] ?? [];
      const next = q.multiSelect ? (now.includes(label) ? now.filter((l) => l !== label) : [...now, label]) : [label];
      return { ...p, [q.question]: next };
    });
  const complete = answersComplete(questions, picked, typed);
  return (
    <div className="question-form">
      {questions.map((q) => (
        <fieldset key={q.question} className="question">
          <legend className="question-text">{q.question}</legend>
          {q.options.length > 0 && (
            <div className="question-options">
              {q.options.map((o) => {
                const on = (picked[q.question] ?? []).includes(o.label);
                return (
                  <button
                    key={o.label}
                    type="button"
                    className={`question-option${on ? ' on' : ''}`}
                    aria-pressed={on}
                    disabled={busy}
                    onClick={() => toggle(q, o.label)}
                  >
                    <span className="question-label">{o.label}</span>
                    {o.description && <span className="question-desc">{o.description}</span>}
                  </button>
                );
              })}
            </div>
          )}
          {q.multiSelect && <span className="question-hint">{t('approvals.several')}</span>}
          {q.other && (
            <input
              type="text"
              className="input question-other"
              aria-label={t('approvals.other')}
              placeholder={t('approvals.other')}
              value={typed[q.question] ?? ''}
              disabled={busy}
              onChange={(e) => {
                const v = e.target.value;
                setTyped((p) => ({ ...p, [q.question]: v }));
              }}
            />
          )}
        </fieldset>
      ))}
      <div className="approval-actions">
        <button type="button" className="btn btn-danger-quiet" disabled={busy} onClick={onSkip}>
          {t('approvals.skip')}
        </button>
        <button type="button" className="btn btn-primary" disabled={busy || !complete} onClick={() => onSend(buildAnswers(questions, picked, typed))}>
          {t('approvals.send')}
        </button>
      </div>
    </div>
  );
}

/** Fired when a notice arrives over the encrypted channel. */
const NOTICES = 'seeagents:notices';
const SEEN = 'seeagents.noticesSeen';
const seenKey = () => phoneStorageKey(SEEN);

/** A restarted desktop numbers notices from zero again. */
export async function unreadNotices(seen: number, load = api.getNotices) {
  const page = await load(seen);
  return page.last < seen ? { reset: true, page: await load(0) } : { reset: false, page };
}

/** Fetch the initial notice section alongside the board before its first paint. */
export async function initialPhoneNotices(): Promise<NoticesPage> {
  const seen = Number(localStorage.getItem(seenKey()) ?? '0') || 0;
  // NoticesBar still owns the persisted seen cursor and refreshes on mount.
  return (await unreadNotices(seen)).page;
}

/** Missed notifications on the phone: what happened since the user last looked. */
export function NoticesBar({ onOpen, initial }: { onOpen: (ref: PaneRef) => void; initial?: NoticesPage }) {
  const { t, lang } = useT();
  const [list, setList] = useState<Notice[]>(() => initial?.notices.slice(-10).reverse() ?? []);
  const [last, setLast] = useState(initial?.last ?? 0);
  const [open, setOpen] = useState(false);
  const requestId = useRef(0);
  useEffect(() => {
    const load = () => {
      const request = ++requestId.current;
      const seen = Number(localStorage.getItem(seenKey()) ?? '0') || 0;
      unreadNotices(seen).then(({ page, reset }) => {
        if (request !== requestId.current) return;
        if (reset) localStorage.setItem(seenKey(), '0');
        setList(page.notices.slice(-10).reverse());
        setLast(page.last);
      }, () => {});
    };
    load();
    window.addEventListener(NOTICES, load);
    window.addEventListener('seeagents:phone-live-ready', load);
    return () => {
      requestId.current++;
      window.removeEventListener(NOTICES, load);
      window.removeEventListener('seeagents:phone-live-ready', load);
    };
  }, []);
  if (list.length === 0) return null;
  const fmt = dateFormat(lang, { hour: '2-digit', minute: '2-digit' });
  const clear = () => {
    requestId.current++;
    localStorage.setItem(seenKey(), String(last));
    setList([]);
  };
  const shape = (k: string) => (k === 'failed' ? 'failed' : k === 'done' ? 'done' : 'needs');
  const fold = (
    <button type="button" className="notices-fold" aria-expanded={open} aria-label={t('notices.toggle', { n: list.length })} onClick={() => setOpen((v) => !v)}>
      <span aria-hidden="true">{t('notices.title')}</span>
      <span className="notice-shapes" aria-hidden="true">
        {list.map((n) => (
          <StatusDot key={n.seq} status={shape(n.kind)} size={8} />
        ))}
      </span>
      <ChevronDown className="chev" size={14} aria-hidden="true" />
    </button>
  );
  if (!open) return fold;
  return (
    <>
      {fold}
      <section className="notices" aria-label={t('notices.title')}>
      <header className="notices-head">
        <span className="grow" />
        <button type="button" className="link-btn small" onClick={clear}>
          {t('notices.clear')}
        </button>
      </header>
      <ul className="library-list">
        {list.map((n) => {
          const at = n.key ? n.key.indexOf(':') : -1;
          const ref = n.key && at > 0 ? { provider: n.key.slice(0, at), id: n.key.slice(at + 1) } : null;
          return (
            <li key={n.seq}>
              <button
                type="button"
                className={`library-row notice notice-${n.kind}`}
                disabled={!ref || !['claude', 'codex', 'antigravity'].includes(ref.provider)}
                onClick={() => ref && onOpen(ref as PaneRef)}
              >
                <span className="library-row-top">
                  <span className={`tag tag-${n.kind}`}>{t(`notices.kind.${n.kind}` as const)}</span>
                  <span className="library-title">{n.title || n.project || 'SeeAgents'}</span>
                  <span className="grow" />
                  <span className="muted small">{fmt.format(new Date(n.at))}</span>
                </span>
                {n.project && <span className="muted small">{n.project}</span>}
              </button>
            </li>
          );
        })}
      </ul>
      </section>
    </>
  );
}
