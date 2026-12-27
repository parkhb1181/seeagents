import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { translate, type TKey } from '../i18n';
import { PermissionMenu, PermissionPicker } from '../components/PermissionModes';
import { api } from '../api';
import * as phoneLib from './phone';
import { currentOption, isDangerous, newSessionPicks, offeredOptions, phoneAxes, rememberedPicks, optionLabel, optionTitle, readPermissionPreference, rememberPermissionPick, withPick, type PermAxis } from './perm';

const opt = (id: string, level: 'safe' | 'caution' | 'danger') => ({ id, label: `L-${id}`, description: `D-${id}`, level });
const claude: PermAxis[] = [
  {
    id: 'mode',
    label: 'Mode',
    default: 'manual',
    options: [opt('manual', 'safe'), opt('acceptEdits', 'caution'), opt('plan', 'safe'), opt('auto', 'caution'), opt('dontAsk', 'safe'), opt('bypassPermissions', 'danger')],
  },
];
const codex: PermAxis[] = [
  { id: 'approval', label: 'Approval', default: 'on-request', options: [opt('untrusted', 'safe'), opt('on-request', 'safe'), opt('auto-review', 'caution'), opt('never', 'danger')] },
  { id: 'sandbox', label: 'Sandbox', default: null, options: [opt('read-only', 'safe'), opt('workspace-write', 'caution'), opt('danger-full-access', 'danger')] },
];
const en = (key: TKey, params?: Record<string, string | number>) => translate('en', key, params);
const ko = (key: TKey, params?: Record<string, string | number>) => translate('ko', key, params);

describe('permission picks', () => {
  it('shows the pick, else the axis default, else nothing (CLI config)', () => {
    expect(currentOption(claude[0], {})).toBe('manual');
    expect(currentOption(claude[0], { mode: 'plan' })).toBe('plan');
    // A mode this server does not offer (an older pick) falls back to the default.
    expect(currentOption(claude[0], { mode: 'gone' })).toBe('manual');
    expect(currentOption(codex[1], {})).toBeNull();
  });

  it('changes one axis and keeps the others', () => {
    const p = { approval: 'never' };
    expect(withPick(p, 'sandbox', 'read-only')).toEqual({ approval: 'never', sandbox: 'read-only' });
    expect(withPick(p, 'approval', 'never')).toBe(p);
  });

  it('names every mode the server lists in each language, with a warning for the dangerous ones', () => {
    expect(optionLabel(en, 'claude', claude[0].options[5])).toBe('Bypass');
    expect(optionLabel(ko, 'claude', claude[0].options[1])).toBe('편집 허용');
    expect(optionTitle(en, 'codex', codex[0].options[3])).toMatch(/^Dangerous: /);
    expect(optionTitle(en, 'codex', codex[0].options[1])).not.toMatch(/Dangerous/);
    // An option this page has no words for keeps the server's own.
    expect(optionLabel(en, 'claude', opt('future', 'safe'))).toBe('L-future');
    expect(optionTitle(en, 'claude', opt('future', 'danger'))).toBe('Dangerous: D-future');
  });
});

describe('PermissionPicker', () => {
  const render = (axes: PermAxis[], picks: Record<string, string>, provider: 'claude' | 'codex' = 'claude') =>
    renderToStaticMarkup(createElement(PermissionPicker, { provider, axes, picks, onPick() {} }));

  it('groups native radios by axis and checks the mode in effect', () => {
    const html = render(claude, { mode: 'acceptEdits' });
    expect(html.match(/type="radio"/g)).toHaveLength(6);
    expect(html.match(/checked=""/g)).toHaveLength(1);
    expect(html).toMatch(/<label class="perm-opt perm-caution on"[^>]*><input [^>]*checked=""[^>]*\/>Accept edits<\//);
    // The dangerous one is marked and says why in its tooltip.
    expect(html).toMatch(/class="perm-opt perm-danger"[^>]*title="Dangerous: [^"]+"/);
  });

  it('names the axes when there are several, and says when the CLI config decides', () => {
    const html = render(codex, {}, 'codex');
    expect(html).toContain('Approval');
    expect(html).toContain('Sandbox');
    expect(html.match(/checked=""/g)).toHaveLength(1);
    expect(html).toContain('perm-config');
    expect(render(claude, {})).not.toContain('perm-axis-name');
  });
});

describe('new session permission draft', () => {
  const agy: PermAxis[] = [
    { id: 'mode', label: 'Mode', default: 'default', options: [opt('default', 'safe'), opt('plan', 'safe'), opt('accept-edits', 'caution')] },
  ];
  it('does not override untouched CLI defaults, but preserves explicitly chosen defaults', () => {
    expect(newSessionPicks(claude, {})).toEqual({});
    expect(newSessionPicks(claude, { mode: 'manual' })).toEqual({ mode: 'manual' });
    expect(newSessionPicks(agy, { mode: 'default' })).toEqual({ mode: 'default' });
    expect(newSessionPicks(codex, { approval: 'on-request' })).toEqual({ approval: 'on-request' });
    expect(newSessionPicks(codex, { approval: 'auto-review', sandbox: 'workspace-write', mode: 'plan' }))
      .toEqual({ approval: 'auto-review', sandbox: 'workspace-write' });
    expect(newSessionPicks(codex, { approval: 'removed', sandbox: 'removed' })).toEqual({});
  });

  it('never starts a new session with a remembered choice that asks for nothing', () => {
    expect(rememberedPicks(claude, { mode: 'bypassPermissions' })).toEqual({});
    expect(rememberedPicks(claude, { mode: 'acceptEdits' })).toEqual({ mode: 'acceptEdits' });
    expect(rememberedPicks(codex, { approval: 'never', sandbox: 'workspace-write' })).toEqual({ sandbox: 'workspace-write' });
    expect(isDangerous(codex, 'sandbox', 'danger-full-access')).toBe(true);
    // Picked for this very session, it holds.
    expect(newSessionPicks(claude, { mode: 'bypassPermissions' })).toEqual({ mode: 'bypassPermissions' });
  });

  it('remembers choices separately by provider and axis, including after a provider switch', () => {
    const storage = new Map<string, string>();
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, value),
      removeItem: (key: string) => storage.delete(key),
    });
    try {
      rememberPermissionPick('claude', 'mode', 'plan');
      rememberPermissionPick('codex', 'approval', 'untrusted');
      rememberPermissionPick('codex', 'sandbox', 'read-only');
      rememberPermissionPick('antigravity', 'mode', 'accept-edits');
      expect(readPermissionPreference('claude')).toEqual({ mode: 'plan' });
      expect(readPermissionPreference('codex')).toEqual({ approval: 'untrusted', sandbox: 'read-only' });
      expect(readPermissionPreference('antigravity')).toEqual({ mode: 'accept-edits' });
      rememberPermissionPick('claude', 'mode', 'manual');
      expect(readPermissionPreference('claude')).toEqual({ mode: 'manual' });
      expect(readPermissionPreference('codex')).toEqual({ approval: 'untrusted', sandbox: 'read-only' });
    } finally { vi.unstubAllGlobals(); }
  });

  it('sends the draft picks with the creation request and no existing session id', async () => {
    const fetcher = vi.fn(async () => new Response(JSON.stringify({ ok: true, session_id: 'new-id' })));
    vi.stubGlobal('fetch', fetcher);
    try {
      for (const [provider, axes, remembered] of [
        ['claude', claude, { mode: 'plan' }],
        ['codex', codex, { approval: 'untrusted', sandbox: 'read-only' }],
        ['antigravity', agy, { mode: 'accept-edits' }],
      ] as const) {
        const permission = newSessionPicks(axes, remembered);
        await api.newSession({ provider, prompt: 'first', permission });
        expect(fetcher).toHaveBeenLastCalledWith('/api/sessions/new', expect.objectContaining({
          method: 'POST', body: JSON.stringify({ provider, prompt: 'first', permission: remembered }),
        }));
      }
    } finally { vi.unstubAllGlobals(); }
  });

  it('the compact draft menu displays the same two picks as the creation form', () => {
    const picks = newSessionPicks(codex, { approval: 'untrusted', sandbox: 'read-only' });
    const html = renderToStaticMarkup(createElement(PermissionMenu, { provider: 'codex', axes: codex, picks, onPick() {} }));
    expect(html).toContain('Untrusted · Read only');
    expect(html).not.toContain('from config');
  });
});

it('offers a phone no option that stops the agent from asking, but shows the one in effect', () => {
  const ids = (current: string | null) => offeredOptions(claude[0], current).map(o => o.id);
  expect(ids('manual')).toContain('bypassPermissions');
  const phone = vi.spyOn(phoneLib, 'phoneMode').mockReturnValue(true);
  expect(ids('manual')).not.toContain('bypassPermissions');
  expect(ids('manual')).toContain('plan');
  expect(ids('bypassPermissions')).toContain('bypassPermissions');
  phone.mockRestore();
});

it('shows on a phone what a new session runs with when the CLI would decide', () => {
  const axis = (id: string, options: string[], fallback: string | null) =>
    ({ id, label: id, default: fallback, options: options.map(o => ({ id: o, label: o, description: '', level: 'safe' as const })) });
  expect(phoneAxes([axis('approval', ['untrusted', 'on-request'], 'on-request'), axis('sandbox', ['read-only', 'workspace-write'], null)])
    .map(a => a.default)).toEqual(['on-request', 'workspace-write']);
});
