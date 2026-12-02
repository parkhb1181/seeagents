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
  return a.source === 'owned' && a.allow_always === true && !a.questions;
}

/** Whether the global bar leaves this one to the pane that shows its session. */
export function shownInPane(a: Approval, openKeys: { has: (k: string) => boolean }): boolean {
  return a.source === 'owned' && openKeys.has(`${a.provider}:${a.session_id}`);
}

const typedOf = (q: ApprovalQuestion, typed: Typed) => (q.other ? (typed[q.question] ?? '').trim() : '');

/** Every question has a pick or (where it takes one) typed text. */
export function answersComplete(questions: ApprovalQuestion[], picked: Picks, typed: Typed): boolean {
  return questions.every((q) => (picked[q.question] ?? []).length > 0 || typedOf(q, typed) !== '');
}

/**
 * The answer map the server expects: question text → label(s) joined with ", " in the
 * choices' own order, then the typed text (which replaces a single pick).
 */
export function buildAnswers(questions: ApprovalQuestion[], picked: Picks, typed: Typed): Record<string, string> {
  const out: Record<string, string> = {};
  for (const q of questions) {
    const labels = q.options.map((o) => o.label).filter((l) => picked[q.question]?.includes(l));
    const text = typedOf(q, typed);
    const parts = text ? (q.multiSelect ? [...labels, text] : [text]) : labels;
    out[q.question] = parts.join(', ');
  }
  return out;
}
