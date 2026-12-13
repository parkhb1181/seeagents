import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { PastSessions } from './History';

const mode = vi.hoisted(() => ({ phone: false, local: false }));
vi.mock('../lib/phone', () => ({ phoneMode: () => mode.phone }));
vi.mock('../state/app', async () => {
  const { DEFAULT_SETTINGS } = await import('../state/defaults');
  return {
    useSettings: () => ({ settings: { ...DEFAULT_SETTINGS, privacy: { ...DEFAULT_SETTINGS.privacy, localSessionsOnly: mode.local } } }),
    useSessionMeta: () => ({ meta: {}, update: () => {} }),
  };
});

const render = () => renderToStaticMarkup(
  <PastSessions query="" hide={new Set()} paneNumbers={new Map()} onOpen={vi.fn()} onOpenNew={vi.fn()} />,
);

it('keeps past sessions on the desktop and on a phone with full access', () => {
  Object.assign(mode, { phone: false, local: true });
  expect(render()).toContain('group-history');
  Object.assign(mode, { phone: true, local: false });
  expect(render()).toContain('group-history');
});

it('hides past sessions on a phone in local session mode, where the desktop refuses the search', () => {
  Object.assign(mode, { phone: true, local: true });
  expect(render()).toBe('');
});

it('names an unshared session error for what it is', async () => {
  const { ApiError, isNotShared } = await import('../api');
  expect(isNotShared(new ApiError(403, 'session_not_shared'))).toBe(true);
  expect(isNotShared(new ApiError(403, 'not_allowed'))).toBe(false);
  expect(isNotShared(new Error('session_not_shared'))).toBe(false);
});
