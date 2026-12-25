import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { QuotaDetails, pacePoints } from './QuotaDetails';
import { parseLevels, ThresholdEditor, PriceEditor } from './QuotaSettings';
import type { PublicAccount, WindowPace } from '../types';
import { headlineWindow, overallQuota } from '../lib/format';

const pace: WindowPace = {
  window_id: 'codex-primary', label: 'Weekly', kind: 'week', remaining_percent: 12,
  window_seconds: 604800, started_at: '2026-11-25T00:00:00Z', resets_at: '2026-12-02T00:00:00Z',
  pct_per_hour: 2, even_pct_per_hour: 0.5, empty_at: '2026-12-01T04:00:00Z', status: 'fast',
  basis: 'recent', samples: [{ at: '2026-11-25T00:00:00Z', remaining: 100 }, { at: '2026-11-28T12:00:00Z', remaining: 60 }],
};
const week = { id: 'codex-primary', label: 'Weekly', remaining_percent: 12, used_percent: 88, window_seconds: 604800, resets_at: pace.resets_at, extra_note: null };
const spark = { ...week, id: 'codex-add-0-p', label: 'Codex Spark Session', remaining_percent: 5, window_seconds: 18000 };
const acct = { provider: 'codex', windows: [week, spark], window_paces: [pace], extra_credits_balance: 17 } as PublicAccount;

describe('quota details', () => {
  it('renders scoped limits, credits and measured pace and keeps weekly headline', () => {
    const html = renderToStaticMarkup(createElement(QuotaDetails, { account: acct, clock: '24h' }));
    expect(html).toContain('5 hours · Codex Spark');
    expect(html).toContain('Credits remaining');
    expect(html).toContain('17');
    expect(html).toContain('2% / hour');
    expect(html).toContain('Estimated depletion');
    expect(html).toContain('<polyline');
    expect(headlineWindow(acct.windows)).toEqual({ win: week, weekly: true });
  });
  it('supports timed-only filtering and plots observed coordinates', () => {
    expect(pacePoints(pace)).toEqual([[0, 0], [50, 40]]);
    const html = renderToStaticMarkup(createElement(QuotaDetails, { account: acct, clock: '24h', pacesOnly: true }));
    expect(html).not.toContain('Codex Spark');
    expect(html).not.toContain('Credits remaining');
  });
  it('validates editable threshold lists and renders both controls', () => {
    expect(parseLevels('20, 10, 20')).toEqual([20, 10]);
    expect(parseLevels('')).toEqual([]);
    for (const bad of ['0', '91', '20,', '3.5', '1,2,3,4,5']) expect(parseLevels(bad)).toBeNull();
    expect(renderToStaticMarkup(createElement(ThresholdEditor, { levels: [20, 10], save: () => {} }))).toContain('20, 10');
    const html = renderToStaticMarkup(createElement(PriceEditor, { prices: [{ model: 'gpt-5', input: 1, output: 2 }], save: () => {} }));
    expect(html).toContain('gpt-5');
    expect(html).toContain('Cache read');
  });
});

describe('account ring headline', () => {
  it('rings the plan-wide limit as % left, not a tighter model limit, and marks its bar', () => {
    const claude = {
      provider: 'claude', label: 'Max', windows: [
        { ...week, id: 'five_hour', label: 'Session (5h)', remaining_percent: 58, window_seconds: 18000 },
        { ...week, id: 'seven_day', label: 'Weekly (7d)', remaining_percent: 42 },
        { ...week, id: 'claude-limit-0', label: 'Fable Weekly', remaining_percent: 33 },
      ], window_paces: [], extra_credits_balance: null,
    } as unknown as PublicAccount;
    const html = renderToStaticMarkup(createElement(QuotaDetails, { account: claude, clock: '24h', compact: true }));
    expect(html).toContain('prov-tone-claude');
    expect(html).toContain('aria-label="Max: overall limit Weekly, 42% left"');
    expect(html).toMatch(/class="quota-ring-pct"[^>]*>42%</);
    expect(html).toMatch(/quota-detail lv-ok quota-binding"><div class="quota-window-summary"><span class="quota-window-label"[^>]*>Weekly</);
    expect(html).not.toContain('Fable Weekly');
  });
});

it('shows the weekly limit instead of the 5-hour one only once it is used up', () => {
  const five = { ...week, id: 'five_hour', label: 'Session (5h)', remaining_percent: 95, window_seconds: 18_000 };
  const left = (remaining_percent: number | null) => ({ ...week, id: 'seven_day', label: 'Weekly (7d)', remaining_percent });
  for (const percent of [0, 0.4]) expect(headlineWindow([five, left(percent)])).toEqual({ win: left(percent), weekly: true });
  for (const percent of [0.5, 12, null]) expect(headlineWindow([five, left(percent)])).toEqual({ win: five, weekly: false });
  const account = { ...acct, enabled: true, last_error: null, windows: [five, left(0)] } as PublicAccount;
  expect(overallQuota([account])).toBe(0);
});

describe('current quota summary', () => {
  it('shows every window with explicit remaining quota and folds the pace details', () => {
    const html = renderToStaticMarkup(createElement(QuotaDetails, { account: acct, clock: '24h', compact: true }));
    expect(html).toContain('5 hours · Codex Spark');
    expect(html).toContain('12% left');
    expect(html).toContain('aria-valuetext="12% left"');
    expect(html).toContain('Expected to run out before reset');
    expect(html).toContain('<details class="quota-pace-disclosure">');
    expect(html).toContain('Actual readings');
    expect(html).toContain('Uniform use');
    expect(html).toContain('Quota used (%)');
  });

  it('shows quota even without pace data and never describes missing data as zero', () => {
    const html = renderToStaticMarkup(createElement(QuotaDetails, {
      account: { ...acct, window_paces: undefined, windows: [week, { ...spark, remaining_percent: null, resets_at: null }] },
      clock: '24h', compact: true,
    }));
    expect(html).toContain('12% left');
    expect(html).toContain('No data');
    expect(html).toContain('Reset time unknown');
    expect(html).not.toContain('0% left');
    expect(html).not.toContain('quota-pace-disclosure');
    expect(html).not.toContain('quota-pace-warning');
  });

  it.each([null, pace.resets_at, '2026-12-03T00:00:00Z', 'invalid'])('keeps non-early forecasts quiet (%s)', empty_at => {
    const html = renderToStaticMarkup(createElement(QuotaDetails, {
      account: { ...acct, window_paces: [{ ...pace, empty_at }] },
      clock: '24h', compact: true,
    }));
    expect(html).not.toContain('quota-pace-warning');
  });
});
