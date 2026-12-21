import { describe, expect, it } from 'vitest';
import { answersComplete, approvalList, approvalsFor, buildAnswers, canAllowAlways, hookAsksFor, paneCards, shownInPane } from './approvals';
import type { Approval, ApprovalQuestion } from '../types';

const a = (over: Partial<Approval>): Approval => ({
  id: 'x',
  source: 'owned',
  provider: 'claude',
  session_id: 's1',
  tool: 'Bash',
  detail: 'ls',
  project: null,
  created_at: '2026-01-01T00:00:00Z',
  ...over,
});

const qs: ApprovalQuestion[] = [
  { question: 'Color?', header: '', options: [{ label: 'Red', description: '' }, { label: 'Blue', description: '' }], multiSelect: false, other: true },
  { question: 'Parts?', header: '', options: [{ label: 'A', description: '' }, { label: 'B', description: '' }], multiSelect: true, other: false },
];

describe('approvals', () => {
  it('picks the owned asks of one session', () => {
    const list = [a({ id: '1' }), a({ id: '2', session_id: 's2' }), a({ id: '3', source: 'hook' })];
    expect(approvalsFor(list, 'claude', 's1').map((x) => x.id)).toEqual(['1']);
    expect(approvalsFor(undefined, 'claude', 's1')).toEqual([]);
  });

  it('leaves asks of open sessions to their pane (owned and hook)', () => {
    const open = new Set(['claude:s1']);
    expect(shownInPane(a({}), open)).toBe(true);
    expect(shownInPane(a({ source: 'hook' }), open)).toBe(true);
    expect(shownInPane(a({ session_id: 's9' }), open)).toBe(false);
    expect(shownInPane(a({ provider: 'codex' }), open)).toBe(false);
  });

  it('maps hook requests to their session by provider and session id', () => {
    const list = [a({ id: '1' }), a({ id: '2', source: 'hook' }), a({ id: '3', source: undefined }),
      a({ id: '4', source: 'hook', session_id: 's2' }), a({ id: '5', source: 'hook', provider: 'codex' })];
    expect(hookAsksFor(list, 'claude', 's1').map((x) => x.id)).toEqual(['2', '3']);
    expect(hookAsksFor(list, 'claude', 's3')).toEqual([]);
  });

  it('publishes the bar list once per change', () => {
    let calls = 0;
    const stop = approvalList.subscribe(() => { calls += 1; });
    approvalList.set([a({ id: 'p1' })]);
    approvalList.set([a({ id: 'p1' })]);
    expect(calls).toBe(1);
    expect(approvalList.get().map((x) => x.id)).toEqual(['p1']);
    approvalList.set([]);
    stop();
    expect(calls).toBe(2);
  });

  it('tracks a visible card by request ID until its last pane unmounts', () => {
    const first = paneCards.mount('ask-1');
    const second = paneCards.mount('ask-1');
    expect(paneCards.snapshot().has('ask-2')).toBe(false);
    first();
    expect(paneCards.snapshot().has('ask-1')).toBe(true);
    second();
    expect(paneCards.snapshot().has('ask-1')).toBe(false);
  });

  it('offers session approval only for supported owned tool requests', () => {
    expect(canAllowAlways(a({ allow_always: true }))).toBe(true);
    expect(canAllowAlways(a({}))).toBe(false);
    expect(canAllowAlways(a({ allow_always: true, questions: qs }))).toBe(false);
    expect(canAllowAlways(a({ allow_always: true, source: 'hook' }))).toBe(false);
  });

  it('builds answers in choice order, typed text where allowed', () => {
    expect(answersComplete(qs, {}, {})).toBe(false);
    expect(answersComplete(qs, { 'Parts?': ['B'] }, { 'Color?': ' green ' })).toBe(true);
    // Typed text on a question without "other" does not count.
    expect(answersComplete(qs, { 'Color?': ['Red'] }, { 'Parts?': 'C' })).toBe(false);
    expect(buildAnswers(qs, { 'Color?': ['Red'], 'Parts?': ['B', 'A'] }, {})).toEqual({ 'Color?': 'Red', 'Parts?': 'A, B' });
    expect(buildAnswers(qs, { 'Color?': ['Red'], 'Parts?': ['A'] }, { 'Color?': 'green' })).toEqual({ 'Color?': 'green', 'Parts?': 'A' });
  });
});

it('takes a question named like an object property as unanswered, then answered', async () => {
  const { answersComplete, buildAnswers } = await import('./approvals');
  const q = { question: 'constructor', header: '', options: [{ label: 'Yes', description: '' }], multiSelect: false, other: true };
  expect(answersComplete([q], {}, {})).toBe(false);
  expect(buildAnswers([q], { constructor: ['Yes'] } as never, {})).toEqual({ constructor: 'Yes' });
});
