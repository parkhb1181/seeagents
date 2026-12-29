import { expect, it } from 'vitest';
import { foldPlans, shownPlans } from './plan';
import { fillEventGap } from './blocks';
import type { ChatEvent, PlanChange, PlanStep, SessionEvents } from '../types';

let at = 0;
const ev = (kind: string, plan?: PlanChange): ChatEvent => ({ offset: ++at, index: 0, kind, text: '', file: '', failed: false, timestamp: '', plan });
const user = () => ev('user');
const step = (text: string, status: PlanStep['status'], id?: string): PlanStep => ({ id, text, status });
const set = (...steps: PlanStep[]) => ev('plan', { op: 'set', steps });
const add = (id: string, text: string) => ev('plan', { op: 'add', step: step(text, 'pending', id) });
const update = (id: string, status: 'running' | 'done' | 'removed') => ev('plan', { op: 'update', id, status });
const look = (steps?: PlanStep[]) => steps?.map(s => `${s.text}:${s.status}`).join(' ');

it('follows tasks by number, and steps by place', () => {
  const tasks = foldPlans([], [user(), add('1', 'a'), add('2', 'b'), add('3', 'c'), update('1', 'done'), update('2', 'running'), update('3', 'removed')]);
  expect(look(tasks.current?.steps)).toBe('a:done b:running');
  const list = [user(), set(step('a', 'running'), step('b', 'pending'), step('c', 'pending')), ev('plan', { op: 'advance' })];
  expect(look(foldPlans([], list).current?.steps)).toBe('a:done b:running c:pending');
  expect(look(foldPlans([], [...list, ev('plan', { op: 'mark', done: [2], start: 3 })]).current?.steps)).toBe('a:done b:done c:running');
});

it('leaves a finished list with its turn and starts the next one anew', () => {
  const next = user();
  const plans = foldPlans([], [user(), add('1', 'a'), update('1', 'done'), next, add('2', 'b')]);
  expect(plans.past.map(p => [p.before, look(p.plan.steps)])).toEqual([[`${next.offset}:0`, 'a:done']]);
  expect(look(plans.current?.steps)).toBe('b:pending');
});

it('keeps an unfinished list below a prompt sent while the agent works, once', () => {
  const events = [user(), set(step('a', 'running'), step('b', 'pending')), user()];
  const plans = foldPlans([], events);
  expect(plans.current).toBeUndefined();
  expect(look(shownPlans(plans, true).current?.steps)).toBe('a:running b:pending');
  expect(shownPlans(plans, true).past).toEqual([]);
  expect(shownPlans(plans, false).past).toHaveLength(1);
  const on = foldPlans([], [...events, set(step('a', 'done'), step('b', 'running'))]);
  expect(on.past).toEqual([]);
  expect(look(on.current?.steps)).toBe('a:done b:running');
});

it('starts from the changes above the loaded page, not counting those it holds', () => {
  const marks = [user(), add('1', 'a'), add('2', 'b')];
  const events = [update('1', 'done')];
  expect(look(foldPlans([...marks, events[0]], events).current?.steps)).toBe('a:done b:pending');
});

it('prefers the list Codex reports live', () => {
  expect(look(shownPlans({ past: [] }, true, [step('x', 'running')]).current?.steps)).toBe('x:running');
});

it('tells a renamed task from another list, and lets a cleared list go', () => {
  const renamed = [user(), add('1', 'a'), user(), ev('plan', { op: 'update', id: '1', text: 'b' })];
  const plans = foldPlans([], renamed);
  expect(plans.past).toEqual([]);
  expect(look(plans.current?.steps)).toBe('b:pending');
  for (const end of [update('1', 'removed'), set()]) {
    const gone = shownPlans(foldPlans([], [user(), add('1', 'a'), user(), { ...end, offset: ++at }]), true);
    expect(gone.past).toEqual([]);
    expect(gone.current).toBeUndefined();
  }
});

it('shows a live list once when its record stands above a new prompt', () => {
  const plans = foldPlans([], [user(), set(step('a', 'running'), step('b', 'pending')), user()]);
  const shown = shownPlans(plans, true, [step('a', 'done'), step('b', 'running')]);
  expect(shown.past).toEqual([]);
  expect(look(shown.current?.steps)).toBe('a:done b:running');
  expect(shownPlans({ past: [] }, true, []).current).toBeUndefined();
});

it('does not bring back an older list when a newer one was emptied', () => {
  const plans = foldPlans([], [user(), set(step('a', 'running')), user(), set(step('b', 'running')), set()]);
  expect(shownPlans(plans, true).current).toBeUndefined();
  expect(plans.past).toHaveLength(1);
});

it('keeps two lists apart that share one of many steps', () => {
  const first = set(step('a', 'done'), step('b', 'done'), step('test', 'done'));
  const plans = foldPlans([], [user(), first, user()]);
  expect(shownPlans(plans, true, [step('x', 'running'), step('y', 'pending'), step('test', 'pending')]).past).toHaveLength(1);
  expect(shownPlans(plans, true, [step('a', 'done'), step('b', 'done'), step('test', 'done')]).past).toHaveLength(0);
});

it('keeps the list of the newest page when the pages between say nothing of it', async () => {
  const at = (offset: number, e: ChatEvent) => ({ ...e, offset });
  const page = (events: ChatEvent[], next_before: number | null, plan_marks?: ChatEvent[]) =>
    ({ provider: 'claude', session_id: 'x', events, has_older: next_before !== null, next_before, plan_marks }) as SessionEvents;
  const mark = at(5, set(step('a', 'running', '1')));
  const filled = await fillEventGap(page([at(100, update('1', 'done'))], 100, [mark]), 10, async () => page([at(50, ev('assistant'))], 50));
  expect(filled.plan_marks).toEqual([mark]);
});

it('keeps two short lists apart that end with the same step', () => {
  const plans = foldPlans([], [user(), set(step('a', 'done'), step('test', 'done')), user(), set(step('b', 'running'), step('test', 'pending'))]);
  expect(plans.past).toHaveLength(1);
});

it('does not take a list left open into the next request', () => {
  for (const end of ['assistant', 'interrupted']) {
    const plans = foldPlans([], [user(), set(step('a', 'running')), ev(end), user()]);
    expect(shownPlans(plans, true).current).toBeUndefined();
    expect(plans.past).toHaveLength(1);
  }
});

it('keeps the list going when a prompt is sent after a progress report', () => {
  const plans = foldPlans([], [user(), set(step('a', 'running')), ev('assistant'), { ...user(), mid_turn: true }]);
  expect(shownPlans(plans, true).current?.steps).toHaveLength(1);
});

it('ends the list once the turn with the added prompt was answered', () => {
  const plans = foldPlans([], [user(), set(step('a', 'running')), { ...user(), mid_turn: true }, ev('assistant'), user()]);
  expect(shownPlans(plans, true).current).toBeUndefined();
  expect(plans.past).toHaveLength(1);
});
