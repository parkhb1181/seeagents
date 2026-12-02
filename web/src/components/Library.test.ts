import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it } from 'vitest';
import type { Schedule } from '../types';
import { ScheduleForm } from './Library';

const props = { folders: ['/project'], onClose() {}, onSaved() {} };

it('offers Antigravity in the new schedule form', () => {
  const html = renderToStaticMarkup(createElement(ScheduleForm, { ...props, initial: null }));
  expect(html).toContain('Antigravity');
  expect(html).toContain('Codex');
  expect(html).toContain('Claude Code');
});

it('keeps the provider locked to Antigravity when editing a continuation', () => {
  const initial: Schedule = {
    id: 'scheduled', name: 'Continue', provider: 'antigravity', cwd: '/project',
    prompt: 'Continue', enabled: true, when: { kind: 'interval', hours: 2 },
    resume: { session_id: 'agy-session' }, created_at: '2026-01-01T00:00:00Z',
    last_run: null, last_error: null, runs: 0, next_run: null,
  };
  const html = renderToStaticMarkup(createElement(ScheduleForm, { ...props, initial }));
  expect(html).toMatch(/aria-pressed="true"[^>]*>.*?Antigravity/);
  expect(html).not.toContain('Claude Code');
  expect(html).not.toContain('Codex');
});
