// Pure helpers for approvals and questions answered in SeeAgents.

import type { Approval, ApprovalQuestion } from '../types';

/** Picked choice labels and typed text, per question text. */
export type Picks = Record<string, string[]>;
export type Typed = Record<string, string>;

/** The owned asks of one session (`provider:id`), oldest first. */
export function approvalsFor(list: Approval[] | undefined, provider: string, id: string): Approval[] {
  return (list ?? []).filter((a) => a.source === 'owned' && a.provider === provider && a.session_id === id);
}

/** The provider offers a session approval, and this is not a question. */
export function canAllowAlways(a: Approval): boolean {
  return a.source === 'owned' && a.allow_always === true && !a.questions && !a.truncated;
}

// A pane can be open before its live feed has delivered a particular question.
let mountedCards: ReadonlyMap<string, number> = new Map();
const cardListeners = new Set<() => void>();
export const paneCards = {
  snapshot: () => mountedCards,
  subscribe(listener: () => void) {
    cardListeners.add(listener);
    return () => { cardListeners.delete(listener); };
  },
  mount(id: string) {
    const change = (delta: number) => {
      const next = new Map(mountedCards);
      const count = (next.get(id) ?? 0) + delta;
      if (count > 0) next.set(id, count);
      else next.delete(id);
      mountedCards = next;
      cardListeners.forEach(listener => listener());
    };
    change(1);
    return () => change(-1);
  },
};

/** Whether the global bar leaves this one to the pane that shows its session
 * (owned asks through the live feed, hook asks through `hookAsksFor`). */
export function shownInPane(a: Approval, openKeys: { has: (k: string) => boolean }): boolean {
  return openKeys.has(`${a.provider}:${a.session_id}`);
}

/** Claude Code hook requests (not owned) of one session: answerable from its pane too. */
export function hookAsksFor(list: readonly Approval[] | undefined, provider: string, id: string): Approval[] {
  return (list ?? []).filter((a) => a.source !== 'owned' && a.provider === provider && a.session_id === id);
}

// The approvals bar's latest list, so a pane can offer its own session's hook request.
let latestApprovals: readonly Approval[] = [];
const listListeners = new Set<() => void>();
export const approvalList = {
  get: () => latestApprovals,
  subscribe(listener: () => void) {
    listListeners.add(listener);
    return () => { listListeners.delete(listener); };
  },
  set(list: readonly Approval[]) {
    if (list === latestApprovals || JSON.stringify(list) === JSON.stringify(latestApprovals)) return;
    latestApprovals = list;
    listListeners.forEach(listener => listener());
  },
};

/** Questions are free text: `constructor` must not find what every object inherits. */
export const answerOf = <T,>(answers: Record<string, T>, question: string): T | undefined =>
  Object.prototype.hasOwnProperty.call(answers, question) ? answers[question] : undefined;

const typedOf = (q: ApprovalQuestion, typed: Typed) => (q.other ? (answerOf(typed, q.question) ?? '').trim() : '');

/** Every question has a pick or (where it takes one) typed text. */
export function answersComplete(questions: ApprovalQuestion[], picked: Picks, typed: Typed): boolean {
  return questions.every((q) => (answerOf(picked, q.question) ?? []).length > 0 || typedOf(q, typed) !== '');
}

/**
 * The answer map the server expects: question text → label(s) joined with ", " in the
 * choices' own order, then the typed text (which replaces a single pick).
 */
export function buildAnswers(questions: ApprovalQuestion[], picked: Picks, typed: Typed): Record<string, string> {
  // No prototype: a question named `__proto__` is an answer like any other.
  const out: Record<string, string> = Object.create(null);
  for (const q of questions) {
    const labels = q.options.map((o) => o.label).filter((l) => answerOf(picked, q.question)?.includes(l));
    const text = typedOf(q, typed);
    const parts = text ? (q.multiSelect ? [...labels, text] : [text]) : labels;
    out[q.question] = parts.join(', ');
  }
  return out;
}
