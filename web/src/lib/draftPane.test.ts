import { afterEach, expect, it, vi } from 'vitest';
import { draftPicks } from './draftPane';

it('takes over the permissions of an earlier draft as remembered ones only', () => {
  const old = { provider: 'claude' as const, permissions: { mode: 'bypassPermissions' } };
  expect(draftPicks(old, 'claude')).toEqual({ inherited: { mode: 'bypassPermissions' } });
  expect(draftPicks({ provider: 'claude', picked: { mode: 'bypassPermissions' } }, 'claude')).toEqual({ picked: { mode: 'bypassPermissions' } });
  expect(draftPicks({ provider: 'claude', picked: { mode: 'plan' } }, 'codex')).toBeUndefined();
});

afterEach(() => { vi.unstubAllGlobals(); vi.resetModules(); });

it('keeps the folder of a new session that opens in a window of its own', async () => {
  const rows = new Map<string, string>([['seeagents.apiToken', 'fixture-login']]);
  vi.stubGlobal('window', {});
  vi.stubGlobal('localStorage', {
    getItem: (k: string) => rows.get(k) ?? null, removeItem: (k: string) => rows.delete(k),
    setItem: (k: string, v: string) => rows.set(k, v),
  });
  vi.stubGlobal('location', new URL('http://127.0.0.1:4747'));
  vi.stubGlobal('fetch', vi.fn(async () => Response.json({ key: btoa('X'.repeat(32)) })));
  const open = async () => {
    vi.resetModules();
    await (await import('./recoveryStorage')).prepareRecovery();
    return import('./draftPane');
  };
  const first = await open();
  const { id } = first.newDraftPane('claude');
  first.setDraftFolder(id, '/work/this');
  const second = await open();
  const { initialFolder } = await import('./newSessionDefaults');
  expect(initialFolder(undefined, second.draftFolder(id), ['/work/latest'])).toBe('/work/this');
  second.clearNewSessionDraft(id);
  expect(first.draftFolder(id)).toBeUndefined();
});
