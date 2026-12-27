// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '../api';

vi.mock('../state/app', async original => ({
  ...await original<typeof import('../state/app')>(),
  useSettings: () => ({ settings: { privacy: {}, sessionMeta: { 'codex:b': { title: 'My name' } } } }),
}));
import { FindSession } from './FindSession';

let root: Root;
let host: HTMLElement;
beforeEach(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  vi.useFakeTimers();
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); vi.useRealTimers(); vi.restoreAllMocks(); });
const item = (provider: 'claude' | 'codex', id: string, title: string) => ({ provider, id, title, cwd: '/w/app', folder: 'app', updated_at: '2026-12-01T00:00:00Z' });

it('lists sessions of any age and opens the one picked', async () => {
  const asked = vi.spyOn(api, 'getHistory').mockResolvedValue({ items: [item('claude', 'a', 'First'), item('codex', 'b', 'Second')], total: 240 });
  const open = vi.fn();
  const close = vi.fn();
  act(() => root.render(<FindSession onOpen={open} onClose={close} />));
  await act(async () => { await vi.advanceTimersByTimeAsync(10); });
  expect(asked.mock.calls[0].slice(0, 3)).toEqual(['', 100, false]);
  const rows = [...document.querySelectorAll<HTMLButtonElement>('.find-session li button')];
  expect(rows.map(r => r.querySelector('.find-title')!.textContent)).toEqual(['First', 'My name']);
  expect(document.body.textContent).toContain('240');
  act(() => rows[1].click());
  expect(open).toHaveBeenCalledWith({ provider: 'codex', id: 'b' });
  expect(close).toHaveBeenCalled();
});

it('says when the history cannot be read', async () => {
  vi.spyOn(api, 'getHistory').mockRejectedValue(new Error('x'));
  act(() => root.render(<FindSession onOpen={() => {}} onClose={() => {}} />));
  await act(async () => { await vi.advanceTimersByTimeAsync(10); });
  expect(document.querySelector('.find-session .inline-error')).not.toBeNull();
});
