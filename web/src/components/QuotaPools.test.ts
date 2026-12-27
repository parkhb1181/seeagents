import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { QuotaCells } from './QuotaTable';
import type { PublicAccount, QuotaWindow } from '../types';

const win = (id: string, label: string, remaining: number, window_seconds: number): QuotaWindow => ({
  id, label, remaining_percent: remaining, used_percent: 100 - remaining, window_seconds, resets_at: null, extra_note: null,
});

describe('account row with separate model pools', () => {
  it('puts the usable Gemini pool in the main columns and the used-up Claude/GPT pool beside it', () => {
    const acct = {
      provider: 'antigravity', label: 'Google AI Ultra', provider_name: 'Antigravity', windows: [
        win('agy-0-0-gemini-weekly', 'Gemini Weekly (7d)', 34, 604800),
        win('agy-0-1-gemini-5h', 'Gemini Session (5h)', 100, 18000),
        win('agy-1-0-3p-weekly', 'Claude/GPT Weekly (7d)', 0, 604800),
      ], window_paces: [], extra_credits_balance: null,
    } as unknown as PublicAccount;
    const html = renderToStaticMarkup(createElement(QuotaCells, { account: acct, clock: '24h' }));
    const weekly = html.slice(html.indexOf('acct-cell-week'), html.indexOf('acct-cell-rest'));
    expect(weekly).toContain('<strong>34%</strong><span>Gemini</span>');
    expect(weekly).not.toContain('lv-critical');
    const rest = html.slice(html.indexOf('acct-cell-rest'));
    expect(rest).toContain('lv-critical');
    expect(rest).toContain('<strong>0%</strong><span>Claude/GPT</span>');
  });
});
