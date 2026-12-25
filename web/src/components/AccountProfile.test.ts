import { createElement as h } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { AccountField, readyAccounts, selectedAccount, reloadProfiles, useProfiles } from './AccountProfile';
import { LimitBanner } from './LimitBanner';
import { buildAccounts, buildBoard, buildDashboard } from '../mock/fixtures';
import { I18nContext, translate, LANGS } from '../i18n';
import type { AccountProfile } from '../types';

describe('CLI account profiles', () => {
  const accounts = buildAccounts().map(a => ({ ...a, last_error: null }));
  const dash = buildDashboard(accounts, 'en');
  const claude = accounts.filter(a => a.provider === 'claude').map((a, i) => ({ ...a, profileRank: i + 1 }));
  const profiles: AccountProfile[] = accounts.map(a => ({
    account_id: a.id, provider: a.provider, state: 'ready',
    dir: null, login_command: null, logout_command: null, login_email: a.email,
  }));

  it('filters by provider, enabled and ready state and follows recommendation rank', () => {
    const reversed = { ...dash, recommendations: [
      { ...dash.recommendations.find(r => r.account_id === claude[1].id)!, rank: 1 },
      { ...dash.recommendations.find(r => r.account_id === claude[0].id)!, rank: 2 },
    ] };
    expect(readyAccounts('claude', profiles, reversed).map(a => a.id)).toEqual([claude[1].id, claude[0].id]);
    expect(readyAccounts('codex', profiles, dash)).toEqual([]);
    const unavailable = profiles.map(p => p.account_id === claude[0].id ? { ...p, state: 'needs_login' as const } : p);
    expect(readyAccounts('claude', unavailable, dash).map(a => a.id)).toEqual([claude[1].id]);
    expect(readyAccounts('claude', profiles, { ...dash, accounts: accounts.map(a => ({ ...a, enabled: false })) })).toEqual([]);
  });

  it('never defaults to a failed profile even if an older dashboard ranked it first', () => {
    const failed = { ...dash, accounts: accounts.map(a => ({ ...a, last_error: 'HTTP 401' })) };
    expect(selectedAccount(readyAccounts('claude', profiles, failed), null)).toBe('');
  });

  it('notes a login to reconnect, and does not default to it, only where a session would use it', () => {
    const marked = { ...dash, accounts: accounts.map(a => a.id === claude[0].id ? { ...a, needs_reconnect: true } : a) };
    const own = readyAccounts('claude', profiles, marked);
    expect(selectedAccount(own, null)).toBe(claude[0].id);
    expect(renderToStaticMarkup(h(AccountField, { ready: own, value: '', onChange: () => {} }))).not.toContain(translate('en', 'gpt.reconnect'));
    const saved = profiles.map(p => ({ ...p, uses_saved_login: p.account_id === claude[0].id }));
    const ready = readyAccounts('claude', saved, marked);
    expect(ready.map(a => a.id)).toEqual([claude[1].id, claude[0].id]);
    expect(selectedAccount(ready, null)).toBe(claude[1].id);
    expect(selectedAccount(ready, claude[0].id)).toBe(claude[0].id);
    for (const lang of LANGS) {
      const html = renderToStaticMarkup(
        h(I18nContext.Provider, { value: { lang, t: (key, params) => translate(lang, key, params) } },
          h(AccountField, { ready, value: claude[1].id, onChange: () => {} })),
      );
      expect(html.split(` · ${translate(lang, 'gpt.reconnect')}`)).toHaveLength(2);
    }
  });

  it('defaults to the first ranked profile and respects explicit selection', () => {
    expect(selectedAccount(claude, null)).toBe(claude[0].id);
    expect(selectedAccount(claude, claude[1].id)).toBe(claude[1].id);
    expect(selectedAccount(claude, '')).toBe('');
    expect(selectedAccount([], claude[0].id)).toBe('');
    expect(selectedAccount(claude.map(a => ({ ...a, profileRank: undefined })), null)).toBe('');
  });

  it('renders the recommended account and default CLI option in all four languages', () => {
    for (const lang of LANGS) {
      const html = renderToStaticMarkup(
        h(I18nContext.Provider, { value: { lang, t: (key, params) => translate(lang, key, params) } },
          h(AccountField, { ready: claude, value: claude[0].id, onChange: () => {} })),
      );
      expect(html).toContain(translate(lang, 'profile.topPick'));
      expect(html).toContain(translate(lang, 'profile.defaultLogin'));
      expect(html).toContain('selected=""');
    }
    expect(renderToStaticMarkup(h(AccountField, { ready: [], value: "", onChange: () => {} }))).toBe('');
  });

  it('renders continuation only for Claude usage-limit banners', () => {
    const session = buildBoard().groups.failed.find(s => s.provider === 'claude')!;
    expect(session.limit).toBeDefined();
    for (const lang of LANGS) {
      const render = (provider: 'claude' | 'codex') => renderToStaticMarkup(
        h(I18nContext.Provider, { value: { lang, t: (key, params) => translate(lang, key, params) } },
          h(LimitBanner, { session: { ...session, provider }, onSwitch: () => {} })),
      );
      expect(render('claude')).toContain(translate(lang, 'profile.continue'));
      expect(render('codex')).not.toContain(translate(lang, 'profile.continue'));
    }
  });
});


it('does not publish an older profile request after a forced reload', async () => {
  const { api } = await import('../api');
  const base: AccountProfile = { account_id: 'example', provider: 'claude', state: 'none', dir: null, login_command: null, logout_command: null, login_email: null };
  let resolveOld!: (p: AccountProfile[]) => void;
  const get = vi.spyOn(api, 'getProfiles')
    .mockImplementationOnce(() => new Promise(resolve => { resolveOld = resolve; }))
    .mockResolvedValueOnce([{ ...base, state: 'ready' }]);
  function Snapshot() { return h('span', null, useProfiles()?.[0]?.state); }
  try {
    const first = reloadProfiles();
    await reloadProfiles(true);
    resolveOld([base]);
    await first;
    expect(renderToStaticMarkup(h(Snapshot))).toContain('ready');
    expect(get).toHaveBeenCalledTimes(2);
  } finally { get.mockRestore(); }
});
