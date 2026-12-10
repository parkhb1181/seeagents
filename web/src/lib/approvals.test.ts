import { describe, expect, it } from 'vitest';
import { answersComplete, approvalsFor, buildAnswers, canAllowAlways, paneCards, shownInPane } from './approvals';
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

  it('leaves owned asks of open sessions to their pane', () => {
    const open = new Set(['claude:s1']);
    expect(shownInPane(a({}), open)).toBe(true);
    expect(shownInPane(a({ source: 'hook' }), open)).toBe(false);
    expect(shownInPane(a({ session_id: 's9' }), open)).toBe(false);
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
