import { useEffect, useRef, useState, type ReactNode } from 'react';
import { api, ApiError } from '../api';
import { useT } from '../i18n';
import { enablePush, forgetCreds, isPhoneOrigin, loadCreds, pair, pairingFromHash, subscribe } from '../lib/phone';
import { useData } from '../state/app';
import type { Approval, ApprovalQuestion } from '../types';
import { Mark, StateCard } from './ui';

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

/** Live events → refresh; push and service worker on secure origins. */
function PhoneBridge() {
  const { t } = useT();
  const { board } = useData();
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

  useEffect(() => {
    if (window.isSecureContext && 'serviceWorker' in navigator) {
      navigator.serviceWorker.register('/sw.js').catch(() => {});
    }
    const stop = subscribe((e) => {
      refresh.current();
      window.dispatchEvent(new Event(CHANGED));
      if (e.type === 'notice' && document.hidden && typeof Notification !== 'undefined' && Notification.permission === 'granted') {
        new Notification('SeeAgents', { body: t('phoneApp.noticeBody'), tag: 'seeagents' });
      }
    });
    return stop;
  }, [t]);

  // A revoked phone gets 401s: forget the pairing so the next load asks for a QR.
  useEffect(() => {
    if (board.error && (board.error as { status?: number }).status === 401) setLost(true);
  }, [board.error]);

  if (lost) {
    return (
      <div className="phone-banner" role="alert">
        {t('phoneApp.revoked')}{' '}
        <button
          type="button"
          className="link-btn"
          onClick={() => {
            forgetCreds();
            location.reload();
          }}
        >
          {t('phoneApp.forget')}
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

/** Permission requests waiting for an answer, with Allow / Deny (desktop and phone). */
export function ApprovalsBar() {
  const { t } = useT();
  const [list, setList] = useState<Approval[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    const load = () => api.getApprovals().then((a) => live && setList(a), () => {});
    load();
    const timer = setInterval(load, isPhoneOrigin() ? 15_000 : 3000);
    window.addEventListener(CHANGED, load);
    return () => {
      live = false;
      clearInterval(timer);
      window.removeEventListener(CHANGED, load);
    };
  }, []);
  if (list.length === 0) return null;
  // An answer that does not reach the computer must not look sent: the card stays and
  // says so. One quiet retry covers a dropped request on a flaky mobile network.
  const answer = (id: string, decision: 'allow' | 'deny', answers?: Record<string, string>) => {
    setBusy(id);
    setFailed(null);
    // 404: already answered (a retry after a lost reply) or expired — nothing left to send.
    const send = () =>
      api.answerApproval(id, decision, answers).then(
        () => undefined,
        (e: unknown) => {
          if (e instanceof ApiError && e.status === 404) return;
          throw e;
        },
      );
    send()
      .catch(() => new Promise((r) => setTimeout(r, 800)).then(send))
      .then(
        () => setList((l) => l.filter((a) => a.id !== id)),
        () => setFailed(id),
      )
      .finally(() => setBusy(null));
  };
  return (
    <section className="approvals" aria-label={t('approvals.title')}>
      {list.map((a) => (
        <div key={a.id} className="approval">
          <div className="approval-text">
            <span className="approval-title">
              {a.project ? `${a.project} · ` : ''}
              {a.questions ? t('approvals.asks') : t('approvals.wants', { tool: a.tool })}
            </span>
            {!a.questions && <pre className="approval-detail">{a.detail}</pre>}
            {failed === a.id && (
              <span className="approval-error" role="alert">
                {t('approvals.failed')}
              </span>
            )}
          </div>
          {a.questions ? (
            <QuestionForm
              questions={a.questions}
              busy={busy === a.id}
              onSend={(answers) => answer(a.id, 'allow', answers)}
              onSkip={() => answer(a.id, 'deny')}
            />
          ) : (
            <div className="approval-actions">
              <button type="button" className="btn btn-danger-quiet" disabled={busy === a.id} onClick={() => answer(a.id, 'deny')}>
                {t('approvals.deny')}
              </button>
              <button type="button" className="btn btn-primary" disabled={busy === a.id} onClick={() => answer(a.id, 'allow')}>
                {t('approvals.allow')}
              </button>
            </div>
          )}
        </div>
      ))}
    </section>
  );
}

/** Choices of an agent's question as buttons; sends once every question has a pick. */
function QuestionForm({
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
  const [picked, setPicked] = useState<Record<string, string[]>>({});
  const toggle = (q: ApprovalQuestion, label: string) =>
    setPicked((p) => {
      const now = p[q.question] ?? [];
      const next = q.multiSelect ? (now.includes(label) ? now.filter((l) => l !== label) : [...now, label]) : [label];
      return { ...p, [q.question]: next };
    });
  const complete = questions.every((q) => (picked[q.question] ?? []).length > 0);
  const send = () => {
    const answers: Record<string, string> = {};
    for (const q of questions) {
      // Keep the choices' own order for multi-select answers.
      answers[q.question] = q.options
        .map((o) => o.label)
        .filter((l) => picked[q.question]?.includes(l))
        .join(', ');
    }
    onSend(answers);
  };
  return (
    <div className="question-form">
      {questions.map((q) => (
        <fieldset key={q.question} className="question">
          <legend className="question-text">{q.question}</legend>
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
          {q.multiSelect && <span className="question-hint">{t('approvals.several')}</span>}
        </fieldset>
      ))}
      <div className="approval-actions">
        <button type="button" className="btn btn-danger-quiet" disabled={busy} onClick={onSkip}>
          {t('approvals.skip')}
        </button>
        <button type="button" className="btn btn-primary" disabled={busy || !complete} onClick={send}>
          {t('approvals.send')}
        </button>
      </div>
    </div>
  );
}
