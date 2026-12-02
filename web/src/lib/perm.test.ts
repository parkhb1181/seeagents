import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { translate, type TKey } from '../i18n';
import { PermissionPicker } from '../components/PermissionModes';
import { currentOption, optionLabel, optionTitle, withPick, type PermAxis } from './perm';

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
