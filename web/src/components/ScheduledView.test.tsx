import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import type { Schedule } from '../types';
import { onceAt, ScheduleForm } from './ScheduledView';

vi.mock('../state/app', async () => {
  const { DEFAULT_SETTINGS } = await import('../state/defaults');
  return { useSettings: () => ({ settings: { ...DEFAULT_SETTINGS, providers: { codex: true, claude: false, antigravity: true } } }) };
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

it('keeps the exact saved time when the date field was not touched', () => {
  const at = '2030-01-02T03:45:37.123Z';
  const d = new Date(at);
  const pad = (n: number) => String(n).padStart(2, '0');
  const shown = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
  expect(onceAt(shown, { kind: 'once', at })).toBe(at);
  expect(onceAt('2031-01-02T03:45', { kind: 'once', at })).toBe('2031-01-02T03:45');
  expect(onceAt(shown, undefined)).toBe(shown);
});
