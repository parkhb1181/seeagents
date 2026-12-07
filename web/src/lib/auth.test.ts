import { afterEach, describe, expect, it, vi } from 'vitest';
import { takeCredentials } from './auth';

describe('local API sign-in', () => {
  it('takes the token or ticket out of the URL and keeps the hash route', () => {
    expect(takeCredentials('http://127.0.0.1:4747/?token=abc#/tray')).toEqual({
      token: 'abc',
      ticket: null,
      clean: '/#/tray',
    });
    expect(takeCredentials('http://127.0.0.1:4747/?ticket=t1&mock=1#/?solo=x')).toEqual({
      token: null,
      ticket: 't1',
      clean: '/?mock=1#/?solo=x',
    });
    expect(takeCredentials('http://127.0.0.1:4747/#/')).toEqual({ token: null, ticket: null, clean: '/#/' });
  });
});

afterEach(() => vi.unstubAllGlobals());

it('recovers a request rejected before dispatch with a fresh shared ticket', async () => {
  vi.resetModules();
  const { fetchLocalApi } = await import('./auth');
  vi.stubGlobal('sessionStorage', { getItem: () => 'old' });
  vi.stubGlobal('localStorage', { getItem: () => 'fresh' });
  const seen: string[] = [];
  vi.stubGlobal('fetch', async (_path: string, init: RequestInit) => {
    const token = new Headers(init.headers).get('Authorization')!;
    seen.push(token);
    return token === 'Bearer old'
      ? Response.json({ error: 'unauthorized' }, { status: 401, headers: { 'X-SeeAgents-Auth': 'rejected' } })
      : Response.json({ ok: true });
  });
  expect((await fetchLocalApi('/api/sessions/send', { method: 'POST', body: '{}' })).ok).toBe(true);
  expect((await fetchLocalApi('/api/board', {})).ok).toBe(true);
  expect(seen).toEqual(['Bearer old', 'Bearer fresh', 'Bearer fresh']);
});

it('parks expired browser credentials until a fresh ticket arrives', async () => {
  vi.resetModules();
  const { fetchLocalApi } = await import('./auth');
  let shared = 'expired';
  vi.stubGlobal('sessionStorage', { getItem: () => null });
  vi.stubGlobal('localStorage', { getItem: () => shared });
  const fetcher = vi.fn().mockImplementationOnce(async () => Response.json({ error: 'unauthorized' },
    { status: 401, headers: { 'X-SeeAgents-Auth': 'rejected' } })).mockResolvedValueOnce(Response.json({}));
  vi.stubGlobal('fetch', fetcher);
  for (const path of ['/api/board', '/api/sessions/codex/demo/events']) {
    expect((await fetchLocalApi(path, {})).status).toBe(401);
  }
  expect(fetcher).toHaveBeenCalledTimes(1);
  shared = 'replacement';
  expect((await fetchLocalApi('/api/board', {})).ok).toBe(true);
});

it('does not replay a send after an upstream 401 or a transport failure', async () => {
  vi.resetModules();
  const { fetchLocalApi } = await import('./auth');
  vi.stubGlobal('sessionStorage', { getItem: () => 'first' });
  vi.stubGlobal('localStorage', { getItem: () => 'second' });
  const fetcher = vi.fn().mockResolvedValueOnce(Response.json({ error: 'unauthorized' }, { status: 401 }))
    .mockRejectedValueOnce(new TypeError('offline'));
  vi.stubGlobal('fetch', fetcher);
  expect((await fetchLocalApi('/api/sessions/send', { method: 'POST' })).status).toBe(401);
  await expect(fetchLocalApi('/api/sessions/send', { method: 'POST' })).rejects.toThrow('offline');
  expect(fetcher).toHaveBeenCalledTimes(2);
});

it('asks the native shell for a fresh sign-in once when every credential is rejected', async () => {
  vi.resetModules();
  const { fetchLocalApi } = await import('./auth');
  vi.stubGlobal('window', { __seeagentsNativeSignIn: true });
  const assign = vi.fn();
  vi.stubGlobal('location', { assign });
  vi.stubGlobal('sessionStorage', { getItem: () => null, setItem: vi.fn() });
  vi.stubGlobal('localStorage', { getItem: () => 'revoked' });
  const fetcher = vi.fn().mockResolvedValue(Response.json({ error: 'unauthorized' },
    { status: 401, headers: { 'X-SeeAgents-Auth': 'rejected' } }));
  vi.stubGlobal('fetch', fetcher);
  await fetchLocalApi('/api/board', {});
  await fetchLocalApi('/api/board', {});
  expect(fetcher).toHaveBeenCalledTimes(1);
  expect(assign.mock.calls).toEqual([['/__seeagents/reauth']]);
});
