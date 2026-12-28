import type { ReactNode } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '../api';

vi.mock('../state/app', async original => ({
  ...await original<typeof import('../state/app')>(),
  useSettings: () => ({ settings: { privacy: {}, sessionMeta: { 'codex:b': { title: 'My name' } } } }),
}));
vi.mock('./ui', async original => ({
  ...await original<typeof import('./ui')>(),
  Dialog: ({ children }: { children: ReactNode }) => <div>{children}</div>,
}));
import { FindSession } from './FindSession';

let view: ReactTestRenderer;
beforeEach(() => { vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true); vi.useFakeTimers(); });
afterEach(() => { act(() => view.unmount()); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });
const item = (provider: 'claude' | 'codex', id: string, title: string) => ({ provider, id, title, cwd: '/w/app', folder: 'app', updated_at: '2026-12-01T00:00:00Z' });

it('lists sessions of any age and opens the one picked', async () => {
  const asked = vi.spyOn(api, 'getHistory').mockResolvedValue({ items: [item('claude', 'a', 'First'), item('codex', 'b', 'Second')], total: 240 });
  const open = vi.fn();
  const close = vi.fn();
  act(() => { view = create(<FindSession onOpen={open} onClose={close} />); });
  await act(async () => { await vi.advanceTimersByTimeAsync(10); });
  expect(asked.mock.calls[0].slice(0, 3)).toEqual(['', 100, false]);
  const rows = view.root.findAllByType('li').map(li => li.findByType('button'));
  expect(rows.map(r => r.findByProps({ className: 'find-title' }).children.join(''))).toEqual(['First', 'My name']);
  expect(JSON.stringify(view.toJSON())).toContain('240');
  act(() => rows[1].props.onClick());
  expect(open).toHaveBeenCalledWith({ provider: 'codex', id: 'b' });
  expect(close).toHaveBeenCalled();
});

it('says when the history cannot be read', async () => {
  vi.spyOn(api, 'getHistory').mockRejectedValue(new Error('x'));
  act(() => { view = create(<FindSession onOpen={() => {}} onClose={() => {}} />); });
  await act(async () => { await vi.advanceTimersByTimeAsync(10); });
  expect(JSON.stringify(view.toJSON())).toContain('inline-error');
});
