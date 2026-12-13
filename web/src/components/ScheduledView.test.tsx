import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import type { Schedule } from '../types';
import { ScheduleForm } from './ScheduledView';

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
