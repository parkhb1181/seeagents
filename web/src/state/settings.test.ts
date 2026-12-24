import { describe, expect, it } from 'vitest';
import { deepMerge } from '../lib/poll';
import { DEFAULT_SETTINGS } from './defaults';
import { compactMinuteOptions, diagnostics, legacyPhonePreferences, matchesSetting, observedThemeUpdate, withoutInvalidField } from './settings';

describe('shared theme preference', () => {
  it('follows explicit and system themes saved by another window', () => {
    for (const theme of ['light', 'dark', 'system'] as const) {
      expect(observedThemeUpdate(theme, { clock: '12h' }, null)).toBe(theme);
    }
  });

  it('does not overwrite a pending or in-flight theme change', () => {
    expect(observedThemeUpdate('light', { theme: 'dark' }, null)).toBeUndefined();
    expect(observedThemeUpdate('dark', null, { theme: 'system' })).toBeUndefined();
  });
});

describe('diagnostics export', () => {
  it('exports only the listed fields even when the server adds new ones', () => {
    const settings = {
      ...DEFAULT_SETTINGS,
      externalNotify: { kind: 'webhook' as const, url: 'private-notification-destination' },
      sessionMeta: { 'claude:private-session': { title: 'private-title' } },
      other: 'private-server-setting',
    };
    const result = diagnostics(settings, { version: '1.0', platform: 'linux', locale: 'en', dataDir: 'private-user-path' }, true);
    expect(result.meta).toEqual({ version: '1.0', platform: 'linux', locale: 'en' });
    expect(JSON.stringify(result)).not.toContain('private');
    expect(result.saveFailed).toBe(true);
  });
});

describe('compact minutes', () => {
  it('shows only options before the actual idle timeout', () => {
    expect(compactMinuteOptions(DEFAULT_SETTINGS.sessions)).toEqual([30, 54]);
    expect(compactMinuteOptions({ ...DEFAULT_SETTINGS.sessions, ownedIdleMinutes: 120, compactIdleMinutes: 42 })).toEqual([30, 42, 54, 90]);
  });

  it('supports small timeouts and the minimum at which auto compaction is impossible', () => {
    expect(compactMinuteOptions({ ...DEFAULT_SETTINGS.sessions, ownedIdleMinutes: 15 })).toEqual([14]);
    expect(compactMinuteOptions({ ...DEFAULT_SETTINGS.sessions, ownedIdleMinutes: 5 })).toEqual([]);
  });
});

describe('recovering a rejected settings patch', () => {
  it('retries valid fields and retains newer user changes to the rejected field', () => {
    const sent = { theme: 'dark' as const, sessions: { compactIdleMinutes: 90, processProbe: false } };
    const retry = withoutInvalidField(sent, 'sessions.compactIdleMinutes');
    expect(retry).toEqual({ theme: 'dark', sessions: { processProbe: false } });
    expect(deepMerge(retry, { sessions: { compactIdleMinutes: 30 } })).toEqual({
      theme: 'dark', sessions: { processProbe: false, compactIdleMinutes: 30 },
    });
    expect(sent.sessions.compactIdleMinutes).toBe(90);
  });

  it('drops an invalid array in full and stops when a reported path is absent', () => {
    const patch = { sessions: { extraCodexRoots: ['relative'] } };
    expect(withoutInvalidField(patch, 'sessions.extraCodexRoots[0]')).toEqual({});
    expect(withoutInvalidField(patch, 'sessions.compactIdleMinutes')).toEqual({});
  });
});

describe('phone preferences', () => {
  it('carries personal display and layout preferences forward from a legacy snapshot', () => {
    const layout = { ...DEFAULT_SETTINGS.layout, sidebarOpen: false };
    const legacy = { ...DEFAULT_SETTINGS, language: 'ja' as const, layout, externalNotify: { kind: 'off' as const, url: 'private' } };
    const overrides = legacyPhonePreferences(legacy, DEFAULT_SETTINGS);
    expect(overrides).toEqual({ language: 'ja', layout });
    const newDesktop = { ...DEFAULT_SETTINGS, theme: 'dark' as const };
    expect(deepMerge(newDesktop, overrides)).toMatchObject({ language: 'ja', theme: 'dark', layout });
  });
});

it('replays an outstanding window patch and removes it only after acknowledgement', async () => {
  const { vi } = await import('vitest');
  const { recordUnconfirmed, replayUnconfirmed } = await import('./settings');
  const data: Record<string, string> = {};
  vi.stubGlobal('localStorage', new Proxy(data, { get(target, name) {
    if (name === 'getItem') return (k: string) => target[k] ?? null;
    if (name === 'setItem') return (k: string, v: string) => { target[k] = v; };
    if (name === 'removeItem') return (k: string) => { delete target[k]; };
    return Reflect.get(target, name);
  } }));
  vi.stubGlobal('navigator', {});
  try {
    const body = { theme: 'dark' as const, clock: '24h' as const };
    const old = { ...body, phoneSessions: ['claude:a'] };
    const key = recordUnconfirmed(null, old)!;
    await expect(replayUnconfirmed(async () => { throw Error('offline'); })).rejects.toThrow('offline');
    expect(JSON.parse(data[key])).toEqual(old);
    const send = vi.fn().mockResolvedValue(undefined);
    await replayUnconfirmed(send);
    expect(send).toHaveBeenCalledWith(body);
    expect(data[key]).toBeUndefined();
  } finally { vi.unstubAllGlobals(); }
});


it('matches every search word against each setting and its category', () => {
  expect(matchesSetting(['기본', '모델'], '세션 · 에이전트', '기본 하위 에이전트 모델')).toBe(true);
  expect(matchesSetting(['기본', '모델'], '계정 · 제공자', '모델 단가 설정')).toBe(false);
  expect(matchesSetting(['accounts', 'price'], 'Accounts', 'Model prices')).toBe(true);
});
