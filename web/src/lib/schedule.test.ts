import { expect, it } from 'vitest';
import type { ScheduleInput } from '../types';
import { scheduleInput } from './schedule';

const form: ScheduleInput = {
  name: 'Edited label', provider: 'claude', cwd: '/project', prompt: 'Continue', enabled: true,
  when: { kind: 'once', at: '2026-04-05T12:00' },
};

it('retains the provider-scoped resume target and paused state when editing a schedule', () => {
  const initial = { ...form, enabled: false, resume: { session_id: 'fixture-session' } };
  const saved = scheduleInput(form, initial);
  expect(saved).toMatchObject({ resume: initial.resume, enabled: false, when: { at: new Date('2026-04-05T12:00').toISOString() } });
  expect(scheduleInput({ ...form, provider: 'codex' }, initial)).toBeNull();
});

it('accepts a new standalone schedule and rejects an empty or invalid local date', () => {
  expect(scheduleInput(form, null)).toMatchObject({ enabled: true, resume: null });
  for (const at of ['', 'not-a-date']) {
    expect(scheduleInput({ ...form, when: { kind: 'once', at } }, null)).toBeNull();
  }
});

it('puts a refused schedule in words, also for the limit banner', async () => {
  const { translate } = await import('../i18n');
  const { scheduleError } = await import('./schedule');
  const t = (k: Parameters<typeof translate>[1], p?: Record<string, string | number>) => translate('en', k, p);
  expect(scheduleError(t, new Error('too_many'))).toBe(translate('en', 'library.err.tooMany'));
  expect(scheduleError(t, new Error('boom'))).toContain('boom');
});
