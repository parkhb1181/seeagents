import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { QuotaPaces, pacePoints } from './QuotaDetails';
import { QuotaCells } from './QuotaTable';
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
  it('draws the measured pace of each limit that has one and keeps weekly headline', () => {
    const html = renderToStaticMarkup(createElement(QuotaPaces, { account: acct, clock: '24h' }));
    expect(html).toContain('2% / hour');
    expect(html).toContain('Runs out around');
    expect(html).toContain('<polyline');
    expect(html).toContain('Actual readings');
    expect(html).toContain('Uniform use');
    expect(html).toContain('Quota used (%)');
    expect(html).not.toContain('Codex Spark');
    expect(headlineWindow(acct.windows)).toEqual({ win: week, weekly: true });
  });
  it('plots observed coordinates', () => {
    expect(pacePoints(pace)).toEqual([[0, 0], [50, 40]]);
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

it('shows the weekly limit instead of the 5-hour one only once it is used up', () => {
  const five = { ...week, id: 'five_hour', label: 'Session (5h)', remaining_percent: 95, window_seconds: 18_000 };
  const left = (remaining_percent: number | null) => ({ ...week, id: 'seven_day', label: 'Weekly (7d)', remaining_percent });
  for (const percent of [0, 0.4]) expect(headlineWindow([five, left(percent)])).toEqual({ win: left(percent), weekly: true });
  for (const percent of [0.5, 12, null]) expect(headlineWindow([five, left(percent)])).toEqual({ win: five, weekly: false });
  const account = { ...acct, enabled: true, last_error: null, windows: [five, left(0)] } as PublicAccount;
  expect(overallQuota([account])).toBe(0);
});

describe('limits of an account row', () => {
  const cells = (account: PublicAccount) => renderToStaticMarkup(createElement(QuotaCells, { account, clock: '24h' }));

  it('shows every limit with what is left and warns when one runs out before its reset', () => {
    const html = cells(acct);
    expect(html).toContain('Codex Spark');
    expect(html).toContain('aria-valuetext="12% left"');
    expect(html).toContain('Expected to run out before reset');
  });

  it('shows limits without pace data and never describes missing data as zero', () => {
    const html = cells({ ...acct, window_paces: undefined, windows: [week, { ...spark, remaining_percent: null, resets_at: null }] });
    expect(html).toContain('aria-valuetext="12% left"');
    expect(html).toContain('aria-valuetext="No data"');
    expect(html).not.toContain('>0%<');
    expect(html).not.toContain('quota-cell-warning');
  });

  it.each([null, pace.resets_at, '2026-12-03T00:00:00Z', 'invalid'])('keeps non-early forecasts quiet (%s)', empty_at => {
    expect(cells({ ...acct, window_paces: [{ ...pace, empty_at }] })).not.toContain('quota-cell-warning');
  });
});
