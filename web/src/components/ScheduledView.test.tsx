import { renderToStaticMarkup } from 'react-dom/server';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { expect, it, vi } from 'vitest';
import { api, ApiError } from '../api';
import { CONTINUE } from '../lib/schedule';
import type { Schedule } from '../types';
import { onceAt, ScheduleForm, ScheduledView } from './ScheduledView';

vi.mock('react-dom', async original => ({ ...await original<object>(), createPortal: (node: unknown) => node }));
vi.mock('../state/app', async () => {
  const { DEFAULT_SETTINGS } = await import('../state/defaults');
  return { useSettings: () => ({ settings: { ...DEFAULT_SETTINGS, providers: { codex: true, claude: false, antigravity: true } } }) };
});

it('keeps Run now disabled after handoff until the list shows the claim has cleared', async () => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', { dispatchEvent: vi.fn() });
  const at = new Date().toISOString();
  const row: Schedule = {
    id: 's', name: 'Review', provider: 'codex', cwd: '/project', prompt: 'Review',
    enabled: true, when: { kind: 'once', at }, created_at: at, resume: { session_id: 'busy' },
    last_run: null, last_error: null, runs: 0, next_run: at,
  };
  const claimed = { ...row, claimed_at: at, next_run: null };
  vi.spyOn(api, 'lostSchedules').mockResolvedValue({ lost: null });
  const list = vi.spyOn(api, 'getSchedules').mockResolvedValue([row]);
  vi.spyOn(api, 'runSchedule').mockResolvedValue(claimed);
  let view!: ReactTestRenderer;
  try {
    await act(async () => { view = create(<ScheduledView folders={[]} />); });
    const run = () => view.root.findByProps({ 'aria-label': 'Run now · Review' }).props;
    await act(async () => run().onClick());
    expect(run().disabled).toBe(true);
    expect(JSON.stringify(view.toJSON())).toContain('Waiting for delivery');
    expect(JSON.stringify(view.toJSON())).not.toContain('Not scheduled');
    list.mockResolvedValue([{ ...row, enabled: false, next_run: null, last_error: 'Interrupted' }]);
    await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
    expect(run().disabled).toBe(false);
    expect(JSON.stringify(view.toJSON())).toContain('Not scheduled');
  } finally {
    await act(async () => view?.unmount());
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it('offers only the agents turned on in Settings for a new schedule', () => {
  const html = renderToStaticMarkup(<ScheduleForm initial={null} folders={['/work']} onClose={vi.fn()} onSaved={vi.fn()} />);
  expect(html).toContain('Codex');
  expect(html).toContain('Antigravity');
  expect(html).not.toContain('Claude Code');
  // The first agent on is picked, not a turned-off Claude.
  expect(html).toMatch(/<label class="seg on"><input[^>]*checked=""\/><img class="prov-mark prov-codex"/);
});

function form(offset: number) {
  const at = new Date(Date.now() + offset).toISOString();
  const initial: Schedule = {
    id: 's', name: 'Review', provider: 'claude', cwd: '/project', prompt: 'Review',
    enabled: true, when: { kind: 'once', at }, created_at: at,
    last_run: at, last_error: null, runs: 1, next_run: null,
  };
  return renderToStaticMarkup(
    <ScheduleForm initial={initial} folders={[]} onClose={vi.fn()} onSaved={vi.fn()} />,
  );
}

it('asks for a future time before saving an expired one-time schedule', () => {
  const html = form(-3600_000);
  expect(html).toContain('Choose a date and time in the future.');
  expect(html).toMatch(/type="datetime-local"[^>]*aria-invalid="true"/);
  expect(html).toMatch(/<button[^>]*disabled=""[^>]*>Save<\/button>/);
});

it('allows saving a future one-time schedule', () => {
  const html = form(3600_000);
  expect(html).not.toContain('Choose a date and time in the future.');
  expect(html).toMatch(/<button(?![^>]*disabled)[^>]*>Save<\/button>/);
});

it('keeps the choices of a limit continuation when it is edited, and says why one is not sent', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', new EventTarget());
  vi.stubGlobal('document', Object.assign(new EventTarget(), { activeElement: null, getElementById: () => null }));
  const at = new Date(Date.now() + 3600_000).toISOString();
  const row: Schedule = {
    id: 's', name: 'Continue', provider: 'claude', cwd: '/project', prompt: 'Continue',
    model: '', effort: 'high', fast: 'fast', enabled: false, when: { kind: 'once', at }, created_at: at,
    resume: { session_id: 'x' }, last_run: null, last_error: 'already_continued', runs: 0, next_run: null,
  };
  vi.spyOn(api, 'lostSchedules').mockResolvedValue({ lost: null });
  vi.spyOn(api, 'getSchedules').mockResolvedValue([row]);
  vi.spyOn(api, 'getModels').mockRejectedValue(new Error('offline'));
  const save = vi.spyOn(api, 'updateSchedule').mockResolvedValue(row);
  let view!: ReactTestRenderer;
  const saved = async (initial: Schedule) => {
    await act(async () => { view = create(<ScheduleForm initial={initial} folders={[]} onClose={vi.fn()} onSaved={vi.fn()} />); });
    await act(async () => view.root.findAllByType('button').find(b => b.children.join('') === 'Save')!.props.onClick());
    await act(async () => view.unmount());
    return save.mock.lastCall![1];
  };
  try {
    expect(await saved(row)).toMatchObject({ model: '', effort: 'high', fast: 'fast' });
    // A new time switches one that ran on again, but not one whose work went on elsewhere.
    const later = async (initial: Schedule) => {
      await act(async () => { view = create(<ScheduleForm initial={initial} folders={[]} onClose={vi.fn()} onSaved={vi.fn()} />); });
      await act(async () => view.root.findByProps({ type: 'datetime-local' }).props.onChange({ target: { value: '2099-01-02T03:04' } }));
      await act(async () => view.root.findAllByType('button').find(b => b.children.join('') === 'Save')!.props.onClick());
      await act(async () => view.unmount());
      return save.mock.lastCall![1].enabled;
    };
    expect(await later(row)).toBe(false);
    expect(await later({ ...row, last_error: 'no luck' })).toBe(true);
    // From the banner: as chosen for its session, which the form says and saving keeps.
    const banner = { ...row, prompt: CONTINUE, model: null, effort: null, fast: undefined };
    const kept = await saved(banner);
    expect(kept).toMatchObject({ model: null, effort: null });
    expect(kept).not.toHaveProperty('fast');
    const hint = 'as chosen for the session when it is sent';
    const shown = (initial: Schedule) => renderToStaticMarkup(<ScheduleForm initial={initial} folders={[]} onClose={vi.fn()} onSaved={vi.fn()} />);
    expect(shown(banner)).toContain(hint);
    expect(shown({ ...banner, prompt: 'Continue' })).not.toContain(hint);
    // One written in Schedules: as before.
    const plain = await saved({ ...row, model: null, effort: null, fast: undefined, resume: null });
    expect(plain).toMatchObject({ model: null, effort: null });
    expect(plain).not.toHaveProperty('fast');
    await act(async () => { view = create(<ScheduledView folders={[]} />); });
    const text = () => JSON.stringify(view.toJSON());
    const reason = 'goes on in a new session on another account';
    expect(text().split(reason)).toHaveLength(2);
    // Switched on again: refused, for the same reason, and with what still works.
    vi.spyOn(api, 'setScheduleEnabled').mockRejectedValue(new ApiError(400, 'already_continued'));
    await act(async () => view.root.findByProps({ role: 'switch' }).props.onClick());
    expect(text().split(reason)).toHaveLength(3);
    expect(text()).toContain('press “Run now”');
    await act(async () => view.unmount());
  } finally {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('keeps the exact saved time when the date field was not touched', () => {
  const at = '2030-01-02T03:45:37.123Z';
  const d = new Date(at);
  const pad = (n: number) => String(n).padStart(2, '0');
  const shown = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
  expect(onceAt(shown, { kind: 'once', at })).toBe(at);
  expect(onceAt('2031-01-02T03:45', { kind: 'once', at })).toBe('2031-01-02T03:45');
  expect(onceAt(shown, undefined)).toBe(shown);
});
