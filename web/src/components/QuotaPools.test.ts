import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { QuotaDetails } from './QuotaDetails';
import type { PublicAccount, QuotaWindow } from '../types';

const win = (id: string, label: string, remaining: number, window_seconds: number): QuotaWindow => ({
  id, label, remaining_percent: remaining, used_percent: 100 - remaining, window_seconds, resets_at: null, extra_note: null,
});

describe('account card headline with separate model pools', () => {
  it('shows the usable Gemini pool in the ring and the used-up Claude/GPT pool as a warning', () => {
    const acct = {
      provider: 'antigravity', label: 'Google AI Ultra', provider_name: 'Antigravity', windows: [
        win('agy-0-0-gemini-weekly', 'Gemini Weekly (7d)', 34, 604800),
        win('agy-0-1-gemini-5h', 'Gemini Session (5h)', 100, 18000),
        win('agy-1-0-3p-weekly', 'Claude/GPT Weekly (7d)', 0, 604800),
      ], window_paces: [], extra_credits_balance: null,
    } as unknown as PublicAccount;
    const html = renderToStaticMarkup(createElement(QuotaDetails, { account: acct, clock: '24h', compact: true }));
    const headline = html.slice(html.indexOf('quota-headline'), html.indexOf('quota-bars'));
    expect(headline).toContain('quota-ring-pct" aria-hidden="true">34%');
    expect(headline).toContain('Weekly · Gemini');
    expect(headline).toContain('model limit');
    expect(headline).toContain('quota-chip-warn');
    expect(headline).toContain('Weekly · Claude/GPT used up');
    expect(headline).not.toContain('lv-critical');
    // Every pool stays visible as a bar.
    expect(html).toContain('Weekly · Claude/GPT</span>');
  });
});
