import { MaskedContent } from './MaskedContent';
import { SegmentButton, Button } from './common';
import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { api, ApiError } from '../api';
import { useT } from '../i18n';
import { isPhoneOrigin } from '../lib/phone';
import { answerOf, answersComplete, approvalList, buildAnswers, canAllowAlways, paneCards, type Picks, type Typed } from '../lib/approvals';
import type { Approval, ApprovalQuestion } from '../types';
import { StatusDot } from './ui';

/** Fired whenever the desktop says something changed (board, approvals). */
export const CHANGED = 'seeagents:changed';

type Decision = Parameters<typeof api.answerApproval>[1];
type Answer = (id: string, decision: Decision, answers?: Record<string, string>) => void;

async function sendAnswer(id: string, decision: Decision, answers?: Record<string, string>) {
  try {
    await api.answerApproval(id, decision, answers);
  } catch (error) {
    // An expired request or one answered elsewhere can already be absent.
    if (error instanceof ApiError && error.status === 404 && !(await api.getApprovals()).some(a => a.id === id)) return;
    throw error;
  }
}

type AnswerSource =
  | { paneRequests: Approval[]; onFailure: () => void }
  | { answered: Set<string>; onAnswered: (id: string) => void };

function useApprovalAnswer(source: AnswerSource) {
  const busy = useRef(new Set<string>());
  const [blocked, setBlocked] = useState<Set<string>>(() => new Set());
  const [failed, setFailed] = useState<Set<string>>(() => new Set());
  // Pane requests answered here, hidden until the live feed drops them.
  const [done, setDone] = useState<Set<string>>(() => new Set());
  const asks = 'paneRequests' in source ? source.paneRequests : null;

  useEffect(() => {
    if (!asks) return;
    const ids = new Set(asks.map(a => a.id));
    for (const id of busy.current) if (!ids.has(id)) busy.current.delete(id);
    setBlocked(prev => prev.size === busy.current.size ? prev : new Set(busy.current));
    const keep = (prev: Set<string>) => {
      const next = new Set([...prev].filter(id => ids.has(id)));
      return next.size === prev.size ? prev : next;
    };
    setFailed(keep);
    setDone(keep);
  }, [asks]);

  const answer: Answer = async (id, decision, answers) => {
    if (busy.current.has(id) || ('answered' in source && source.answered.has(id))) return;
    busy.current.add(id);
    setBlocked(new Set(busy.current));
    setFailed(prev => { const next = new Set(prev); next.delete(id); return next; });
    try {
      await sendAnswer(id, decision, answers).catch(async error => {
        // The polling bar retries a dropped request once. 502 confirms failed delivery.
        if ('paneRequests' in source || (error instanceof ApiError && error.status === 502)) throw error;
        await new Promise(resolve => setTimeout(resolve, 800));
        await sendAnswer(id, decision, answers);
      });
      // The bar reloads at once: an answer from a pane must not reappear there until the next poll.
      if (isPhoneOrigin() || 'paneRequests' in source) window.dispatchEvent(new Event(CHANGED));
      // A live pane hides the answered request itself: its feed may never send the
      // update that drops it, and a card left locked could not be answered again.
      if ('paneRequests' in source) setDone(prev => new Set(prev).add(id));
      else {
        source.answered.add(id);
        source.onAnswered(id);
      }
    } catch {
      setFailed(prev => new Set(prev).add(id));
      if ('onFailure' in source) source.onFailure();
    }
    busy.current.delete(id);
    setBlocked(new Set(busy.current));
  };
  return { answer, blocked, failed, setFailed, done };
}

/** Where a bar card came from: its session's title, and a way to open it. */
export interface ApprovalOrigin { title: string; open: () => void }

function ApprovalCard({ approval, pane = false, busy, failed, answer, origin, elsewhere = false }: {
  approval: Approval; pane?: boolean; busy: boolean; failed: boolean; answer: Answer; origin?: ApprovalOrigin; elsewhere?: boolean;
}) {
  const { t } = useT();
  const { id, detail, project, tool } = approval;
  // Not shown in full: only to be denied, a question too.
  const questions = approval.truncated ? undefined : approval.questions;
  useEffect(() => pane ? paneCards.mount(id) : undefined, [pane, id]);
  const title = questions ? t('approvals.asks') : t('approvals.wants', { tool });
  const error = <>
    {approval.truncated && <span className="approval-error" role="note">{t('approvals.truncated')}</span>}
    {failed && <span className="approval-error" role="alert">{t('approvals.failed')}</span>}
  </>;
  const description = !questions && (!pane || detail) && (
    pane ? <MaskedContent><pre className="needs-ask pane-ask-detail">{detail}</pre></MaskedContent>
      : <MaskedContent><pre className="approval-detail">{detail}</pre></MaskedContent>
  );
  const actions = questions ? (
    <QuestionForm questions={questions} busy={busy}
      onSend={answers => answer(id, 'allow', answers)} onSkip={() => answer(id, 'deny')} />
  ) : (
    <div className={pane ? 'approval-actions pane-ask-actions' : 'approval-actions'}>
      <Button type="button" variant="danger-quiet" disabled={busy} onClick={() => answer(id, 'deny')}>
        {t('approvals.deny')}
      </Button>
      {canAllowAlways(approval) && (
        <Button type="button" disabled={busy} onClick={() => answer(id, 'allow_always')}>
          {t('approvals.allowAlways')}
        </Button>
      )}
      {!approval.truncated && <Button type="button" variant="primary" disabled={busy} onClick={() => answer(id, 'allow')}>
        {t('approvals.allow')}
      </Button>}
    </div>
  );
  if (pane) return (
    <div className={`needs-card pane-ask${approval.source === 'owned' ? '' : ' hook-ask'}`} role="group" aria-label={title}>
      <span className="needs-title"><StatusDot status="needs" /> {title}</span>
      {description}{actions}{error}
    </div>
  );
  return (
    <div className="approval">
      <div className="approval-text">
        {elsewhere && <span className="approval-from">{t('approvals.elsewhere')}</span>}
        <span className="approval-title">
          <StatusDot status="needs" size={8} />
          {project ? `${project} · ` : ''}{origin ? <>{origin.title} · </> : null}{title}
          {origin && <button type="button" className="link-btn approval-open" onClick={origin.open}>{t('approvals.openSession')}</button>}
        </span>
        {description}{error}
      </div>
      {actions}
    </div>
  );
}

export function PaneAsks({ asks, onFailure }: { asks: Approval[]; onFailure: () => void }) {
  const { answer, blocked, failed, done } = useApprovalAnswer({ paneRequests: asks, onFailure });
  return <>{asks.filter(a => !done.has(a.id)).map(a => (
    <ApprovalCard key={a.id} approval={a} pane busy={blocked.has(a.id)} failed={failed.has(a.id)} answer={answer} />
  ))}</>;
}

/**
 * Permission requests waiting for an answer, with Allow / Deny (desktop and phone).
 * `skip`: asks a pane already shows (owned sessions open on the desktop).
 */
export function ApprovalsBar({ skip, initial, remoteList, origin, elsewhere = false }: {
  skip?: (a: Approval) => boolean; initial?: Approval[]; remoteList?: Approval[];
  /** The session a request belongs to, when it is on the board (desktop). */
  origin?: (a: Approval) => ApprovalOrigin | undefined;
  /** A conversation is on screen that these requests do not come from: say so. */
  elsewhere?: boolean;
} = {}) {
  const { t } = useT();
  const [list, setList] = useState<Approval[]>(initial ?? []);
  const answered = useRef(new Set<string>());
  const { answer, blocked, failed, setFailed } = useApprovalAnswer({
    answered: answered.current,
    onAnswered: id => setList(list => list.filter(a => a.id !== id)),
  });
  const managed = remoteList !== undefined;
  useEffect(() => {
    if (managed) return;
    let live = true;
    // Only what this page shows depends on it: the server raises the notices itself.
    const load = () => document.hidden ? undefined : api.getApprovals().then((a) => live && setList(a.filter(item => !answered.current.has(item.id))), () => {});
    if (initial === undefined) load();
    const timer = setInterval(load, isPhoneOrigin() ? 15_000 : 3000);
    window.addEventListener(CHANGED, load);
    document.addEventListener('visibilitychange', load);
    return () => {
      live = false;
      clearInterval(timer);
      window.removeEventListener(CHANGED, load);
      document.removeEventListener('visibilitychange', load);
    };
  }, [managed]);
  const available = remoteList?.filter(a => !answered.current.has(a.id)) ?? list;
  useEffect(() => { if (!managed) approvalList.set(list); }, [managed, list]);
  const mounted = useSyncExternalStore(paneCards.subscribe, paneCards.snapshot, paneCards.snapshot);
  const shown = skip ? available.filter(a => !mounted.has(a.id) || !skip(a)) : available;
  const missingFailure = [...failed].some(id => !shown.some(a => a.id === id));
  if (shown.length === 0 && !missingFailure) return null;
  return (
    <section className="approvals" aria-label={t('approvals.title')}>
      {missingFailure && <div className="approval-error" role="alert">{t('approvals.failed')} <button type="button" className="link-btn" onClick={() => setFailed(prev => new Set([...prev].filter(id => shown.some(a => a.id === id))))}>{t('common.close')}</button></div>}
      {shown.map((a) => (
        <ApprovalCard key={a.id} approval={a} busy={blocked.has(a.id)} failed={failed.has(a.id)} answer={answer} origin={origin?.(a)} elsewhere={elsewhere} />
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
      const now = answerOf(p, q.question) ?? [];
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
                const on = (answerOf(picked, q.question) ?? []).includes(o.label);
                return (
                  <SegmentButton
                    key={o.label}
                    className="question-option"
                    selected={on}
                    disabled={busy}
                    onClick={() => toggle(q, o.label)}
                  >
                    <span className="question-label">{o.label}</span>
                    {o.description && <span className="question-desc">{o.description}</span>}
                  </SegmentButton>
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
              value={answerOf(typed, q.question) ?? ''}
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
        <Button type="button" variant="danger-quiet" disabled={busy} onClick={onSkip}>
          {t('approvals.skip')}
        </Button>
        <Button type="button" variant="primary" disabled={busy || !complete} onClick={() => onSend(buildAnswers(questions, picked, typed))}>
          {t('approvals.send')}
        </Button>
      </div>
    </div>
  );
}
