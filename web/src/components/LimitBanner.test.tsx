import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { api } from '../api';
import { translate } from '../i18n';
import { SCHEDULES_CHANGED } from '../lib/schedule';
import { buildBoard } from '../mock/fixtures';
import type { Schedule, SessionMeta } from '../types';
import { LimitBanner } from './LimitBanner';

const mock = vi.hoisted(() => ({ meta: {} as Record<string, SessionMeta> }));
vi.mock('../state/app', async original => ({
  ...await original<typeof import('../state/app')>(),
  useSessionMeta: () => ({ meta: mock.meta, update: () => {} }),
}));

const NOW = Date.parse('2026-12-25T10:00:00Z');
const iso = (minutes: number) => new Date(NOW + minutes * 60_000).toISOString();
const base = buildBoard().groups.failed.find(s => s.provider === 'claude')!;
const session = { ...base, updated_at: iso(-5), limit: { ...base.limit!, reset_at: iso(10) } };
const key = `claude:${session.id}`;
const scheduled: Schedule = {
  id: 's', name: 'Continue', provider: 'claude', cwd: '/work', enabled: true,
  prompt: 'Continue where you left off before the usage limit stopped you.',
  when: { kind: 'once', at: iso(12) }, resume: { session_id: session.id },
  created_at: iso(-4), last_run: null, last_error: null, runs: 0, next_run: iso(12),
};

let view: ReactTestRenderer;
let events: EventTarget;
beforeEach(() => {
  vi.useFakeTimers({ now: NOW });
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  events = new EventTarget();
  vi.stubGlobal('window', events);
  mock.meta = {};
});
afterEach(async () => {
  await act(async () => view?.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const open = async (list: Schedule[]) => {
  const get = vi.spyOn(api, 'getSchedules').mockResolvedValue(list);
  await act(async () => { view = create(<LimitBanner session={session} onSwitch={vi.fn()} />); });
  return get;
};
const text = () => JSON.stringify(view.toJSON());
const button = (label: string) => view.root.findAllByType('button').find(b => b.children.join('') === label);
const en = (k: Parameters<typeof translate>[1]) => translate('en', k);

it('schedules the continuation with the model, effort and speed of the session', async () => {
  await open([]);
  const save = vi.spyOn(api, 'createSchedule').mockResolvedValue(scheduled);
  await act(async () => button(en('limit.continueLater'))!.props.onClick());
  // Nothing was chosen: nothing is named.
  expect(save.mock.lastCall![0]).toMatchObject({ model: undefined, effort: undefined, fast: undefined });
  await act(async () => view.unmount());

  mock.meta = { [key]: { model: 'opus', effort: '', fast: 'fast' } };
  await open([]);
  await act(async () => button(en('limit.continueLater'))!.props.onClick());
  expect(save.mock.lastCall![0]).toMatchObject({ model: 'opus', effort: '', fast: 'fast' });
});

it('says that the limit reset once its time passes, with no timer left after that', async () => {
  await open([]);
  expect(text()).toContain('resets');
  await act(async () => { await vi.advanceTimersByTimeAsync(9 * 60_000); });
  expect(text()).toContain('resets');
  await act(async () => { await vi.advanceTimersByTimeAsync(61_000); });
  expect(text()).toContain('which reset at');
  expect(text()).not.toContain('resets');
  expect(button(en('limit.continueSoon'))).toBeDefined();
  expect(vi.getTimerCount()).toBe(0);
});

it('says why a scheduled continuation of this stop ended, not that of an earlier one', async () => {
  const failed = { ...scheduled, enabled: false, next_run: null, last_error: 'claude is not installed', failed_at: iso(-1) };
  await open([failed]);
  expect(text()).toContain('claude is not installed');
  expect(button(en('limit.continueLater'))).toBeDefined();
  await act(async () => view.unmount());
  await open([{ ...failed, failed_at: iso(-60) }]);
  expect(text()).not.toContain('claude is not installed');
  await act(async () => view.unmount());
  await open([failed, { ...scheduled, id: 'again' }]);
  expect(text()).not.toContain('claude is not installed');
  expect(button(en('limit.continueLater'))).toBeUndefined();
});

it('says what became of the scheduled message when the session goes on elsewhere', async () => {
  const get = await open([scheduled]);
  const told = vi.fn();
  events.addEventListener(SCHEDULES_CHANGED, told);
  vi.spyOn(api, 'handoffSession').mockResolvedValue({ ok: true, session_id: 'next', account_id: 'a', account_label: 'A', cwd: '/work' });
  get.mockResolvedValue([{ ...scheduled, enabled: false, next_run: null, last_error: 'already_continued', failed_at: iso(0) }]);
  await act(async () => button(en('profile.continue'))!.props.onClick());
  expect(told).toHaveBeenCalledOnce();
  expect(text()).toContain(en('library.err.continued'));
  expect(text()).toContain(en('profile.continueHint'));
});

it('does not offer to schedule again while the message is being sent', async () => {
  const get = await open([scheduled]);
  get.mockResolvedValue([{ ...scheduled, next_run: null, claimed_at: iso(12) }]);
  await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
  expect(button(en('limit.continueLater'))).toBeUndefined();
  // Still followed, so the outcome shows.
  get.mockResolvedValue([{ ...scheduled, enabled: false, next_run: null, last_error: 'no luck', failed_at: iso(12) }]);
  await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
  expect(text()).toContain('no luck');
});

it('notices a continuation the server made by itself', async () => {
  const get = await open([scheduled]);
  get.mockResolvedValue([{ ...scheduled, enabled: false, next_run: null, last_error: 'already_continued', failed_at: iso(0) }]);
  await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
  expect(text()).toContain(en('library.err.continued'));
});
