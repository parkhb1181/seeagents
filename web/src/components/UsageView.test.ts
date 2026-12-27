import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { expect, it, vi } from 'vitest';
import { api } from '../api';
import { csvText, dailyTokens, projectFolderName, UsageTables, UsageView } from './UsageView';
import { I18nContext, LANGS, translate, type TFn } from '../i18n';
import { syncErrorText } from './QuotaDetails';
import { SidebarFoot } from './SidebarFoot';
import { Accounts } from '../screens/Accounts';
import { Tray } from '../screens/Tray';
import { allQuotaFailed, displayAccounts, overallQuota, rankedAccounts, topRecommendation } from '../lib/format';
import * as poll from '../lib/poll';
import type { BurnRecommendation, PublicAccount, UsageRow } from '../types';

const accounts = [{
  id: 'active', provider: 'codex', provider_name: 'Codex', label: 'Work account', plan: 'Plus',
  email: 'demo@example.com', enabled: true, last_synced_at: null, last_error: null,
  windows: [{ id: 'weekly', label: 'Weekly', remaining_percent: 74, resets_at: null }], window_paces: [], banked_resets: [],
}, {
  id: 'paused', enabled: false, provider: 'codex', label: 'Paused account', windows: [], window_paces: [], banked_resets: [],
}] as PublicAccount[];

const dashboard = () => ({
  data: { accounts, recommendations: [], news: { feed_items: [] }, generated_at: new Date().toISOString() },
  error: null, loading: false, refresh: () => {},
});

vi.mock('../state/app', async importOriginal => ({
  ...await importOriginal<typeof import('../state/app')>(),
  useDashboard: () => dashboard(),
  useData: () => ({ board: { data: null, loading: false }, dashboard: dashboard() }),
}));

const row: UsageRow = {
  day: '2026-12-04', provider: 'codex', model: 'gpt-demo', project: '/Users/demo/work/repo',
  input: 10, output: 20, cache_read: 30, cache_write: 40, cost: 0.5, price_source: 'list',
};

it('shows new tokens even when two large totals round to the same compact label', () => {
  const read = vi.spyOn(poll, 'usePoll');
  try {
    for (const total of [19_031_552_225, 19_032_475_125]) {
      read.mockReturnValue({ data: { rows: [{ ...row, input: total - 90 }],
        skipped: { oversized: 0, unparsable: 0, unreadable_files: 0 } }, error: null,
        loading: false, refresh: vi.fn(), set: vi.fn() });
      expect(renderToStaticMarkup(createElement(UsageView))).toContain(`<strong>${total.toLocaleString('en')}</strong>`);
    }
  } finally {
    read.mockRestore();
  }
});

it('warns only for partial totals, even when no rows could be read', () => {
  const read = vi.spyOn(poll, 'usePoll');
  try {
    const render = (rows: UsageRow[], oversized: number, unparsable: number, unreadable_files: number) => {
      read.mockReturnValue({ data: { rows, skipped: { oversized, unparsable, unreadable_files } },
        error: null, loading: false, refresh: vi.fn(), set: vi.fn() });
      return renderToStaticMarkup(createElement(UsageView));
    };
    expect(render([row], 0, 0, 0)).not.toContain('Totals may be incomplete');
    expect(render([row], 1, 2, 3)).toContain('Totals may be incomplete (6 skipped)');
    expect(render([], 0, 0, 1)).toContain('Totals may be incomplete (1 skipped)');
  } finally {
    read.mockRestore();
  }
});

it('keeps formula-looking model and project names as text', () => {
  for (const name of ['=1+1', '  +1', '-1', '@project', '\tname', '\rname']) {
    expect(csvText(name)).toContain("'" + name);
  }
});

it('preserves plain text and escapes CSV delimiters, quotes and line breaks', () => {
  expect(csvText('my-project')).toBe('my-project');
  expect(csvText('a,"b"\rc')).toBe('"a,""b""\rc"');
});

it('keeps current quota and range controls in separate sections even during loading', () => {
  const html = renderToStaticMarkup(createElement(UsageView));
  const quota = html.slice(html.indexOf('id="usage-quota-title"'), html.indexOf('id="usage-statistics-title"'));
  const stats = html.slice(html.indexOf('id="usage-statistics-title"'));
  expect(quota).toContain('Current quota');
  expect(quota).toContain('Work account');
  expect(quota).toContain('Plus');
  expect(quota).toContain('prov-codex');
  expect(quota).toContain('74% left');
  expect(quota).not.toContain('Paused account');
  expect(quota).not.toContain('30 days');
  expect(quota).not.toContain('CSV');
  expect(stats).toContain('Token &amp; cost statistics');
  expect(stats).toContain('7 days');
  expect(stats).toContain('30 days');
  expect(stats).toContain('90 days');
  expect(stats).toContain('CSV');
});

it('excludes failed readings from overall quota', () => {
  const good = accounts[0];
  const failed = { ...good, id: 'failed', last_error: 'offline', windows: [{ ...good.windows[0], remaining_percent: 0 }] };
  expect(overallQuota([good, failed])).toBe(74);
  expect(overallQuota([failed])).toBeNull();
});

it('uses the advisor decision for short outages and lists stale accounts last', () => {
  const recent = { ...accounts[0], last_error: 'HTTP 429', quota_eligible: true };
  const stale = { ...recent, id: 'stale', quota_eligible: false };
  expect(overallQuota([recent, stale])).toBe(74);
  const recs = [{ account_id: stale.id, rank: 1 }] as BurnRecommendation[];
  expect(rankedAccounts([stale, recent], recs)).toEqual([recent]);
  expect(displayAccounts([stale, recent], recs)).toEqual([recent, stale]);
  expect(topRecommendation([stale, recent], recs)).toBeUndefined();
});

it('leaves accounts of a provider that is off out everywhere but on the account screen', () => {
  const off = { ...accounts[0], id: 'off', provider: 'claude', provider_name: 'Claude', label: 'Switched off', last_error: 'offline',
    quota_eligible: false, provider_enabled: false } as PublicAccount;
  const recs = [{ account_id: off.id, rank: 1 }] as BurnRecommendation[];
  expect(displayAccounts([off, accounts[0]], recs)).toEqual([accounts[0]]);
  expect(topRecommendation([off], recs)).toBeUndefined();
  expect(allQuotaFailed([off])).toBe(false);
  accounts.push(off);
  try {
    const html = (screen: Parameters<typeof renderToStaticMarkup>[0]) => renderToStaticMarkup(screen);
    expect(html(createElement(Accounts, {}))).toContain('Switched off');
    expect(html(createElement(UsageView))).not.toContain('Switched off');
    expect(html(createElement(Tray))).not.toMatch(/Switched off|tray-acct[^>]*>Claude/);
    expect(html(createElement(SidebarFoot, { compact: false, accountsOpen: false }))).not.toContain('Switched off');
  } finally {
    accounts.pop();
  }
});

it('takes nothing from a limit that has reset since the last good reading', () => {
  const account = accounts[0];
  const { windows } = account;
  const at = (hours: number) => new Date(Date.now() + hours * 3_600_000).toISOString();
  account.windows = [
    { id: 'five_hour', label: 'Session (5h)', remaining_percent: 0, used_percent: 100, window_seconds: 18_000, resets_at: at(-16), extra_note: null },
    { id: 'seven_day', label: 'Weekly (7d)', remaining_percent: 95, used_percent: 5, window_seconds: 604_800, resets_at: at(48), extra_note: null },
  ];
  account.last_error = 'Local login asleep. Open or run Codex once.';
  account.quota_eligible = true;
  const screens = () => [
    createElement(Accounts, {}), createElement(UsageView), createElement(Tray),
    createElement(SidebarFoot, { compact: false, accountsOpen: false }),
  ].map(screen => renderToStaticMarkup(screen));
  try {
    expect(overallQuota([account])).toBe(95);
    const [card, usage, tray, foot] = screens();
    // The table has a column for each limit; the usage screen a ring for the tightest.
    expect(card).toMatch(/acct-cell-five.*?<strong>—<.*?acct-cell-week.*?<strong>95%</);
    expect(usage).toMatch(/class="quota-ring-pct"[^>]*>95%</);
    for (const html of [card, usage]) expect(html).toContain('No data');
    for (const html of [card, usage, tray, foot]) {
      expect(html).toMatch(/95%/);
      expect(html).not.toMatch(/\b0%( left)?</);
    }
    expect(renderToStaticMarkup(createElement(SidebarFoot, { compact: true, accountsOpen: false }))).toContain('lv-ok');
    // A limit without a reset time, or one still running, stays as it was read.
    account.windows[0].resets_at = null;
    expect(overallQuota([account])).toBe(0);
    account.windows[0].resets_at = at(1);
    expect(overallQuota([account])).toBe(0);
    // So does everything a successful check reported.
    account.windows[0].resets_at = at(-1);
    account.last_error = null;
    expect(overallQuota([account])).toBe(0);
    expect(screens()[0]).toMatch(/acct-cell-five.*?<strong>0%</);
  } finally {
    account.windows = windows;
    account.last_error = null;
    delete (account as Partial<PublicAccount>).quota_eligible;
  }
});

it('dates failed readings on the account card, in current quota, the tray and the sidebar', () => {
  const account = accounts[0];
  account.last_error = 'offline';
  try {
    const earlier = new Date(Date.now() - 2 * 86_400_000).toISOString();
    for (const [time, expected] of [[null, 'Last successful sync time unknown'], [earlier, 'Synced 2 days ago']]) {
      account.last_synced_at = time;
      const card = renderToStaticMarkup(createElement(Accounts, {}));
      expect(card).toContain(`Sync failed: offline · ${expected}</p>`);
      const usage = renderToStaticMarkup(createElement(UsageView));
      expect(usage).toContain(`Sync failed · </span>${expected}`);
      const warning = `Sync failed · ${expected}`;
      const tray = renderToStaticMarkup(createElement(Tray));
      expect(tray).toContain(warning);
      expect(tray).toContain('All quota checks failed');
      expect(card).toContain('All quota checks failed');
      expect(tray).toContain('Dashboard updated now');
      expect(tray).not.toContain('Synced now');
      const foot = renderToStaticMarkup(createElement(SidebarFoot, { compact: false, accountsOpen: false }));
      expect(foot).toContain('foot-warn');
      expect(foot.match(/<li [^>]*title="([^"]*)"/)?.[1]).toContain(warning);
      expect(foot.match(/<span class="sr-only">([^<]*)/)?.[1]).toContain(warning);
    }
  } finally {
    account.last_error = account.last_synced_at = null;
  }
});

it('tells a sleeping login and one to reconnect from an unusable one, in every language', () => {
  const account = accounts[0];
  try {
    for (const lang of LANGS) {
      const t: TFn = (key, params) => translate(lang, key, params);
      const asleep = syncErrorText('Local login asleep. Open or run Claude Code once.', t, false);
      expect(asleep).toBe(t('acct.asleep', { app: 'Claude Code' }));
      expect(asleep).toContain('Claude Code');
      expect(asleep).not.toContain(t('gpt.unavailable'));
      const card = () => renderToStaticMarkup(createElement(I18nContext.Provider, { value: { lang, t } }, createElement(Accounts, {})));
      account.needs_reconnect = false;
      expect(card()).not.toContain(t('gpt.reconnect'));
      account.needs_reconnect = true;
      expect(card()).toContain(t('gpt.reconnect'));
    }
    expect(new Set(LANGS.map(lang => translate(lang, 'acct.asleep', { app: 'Codex' }))).size).toBe(LANGS.length);
  } finally { delete account.needs_reconnect; }
});

it('shortens project labels for both path separators without merging same-named projects', () => {
  expect(projectFolderName('/Users/demo/work/repo/')).toBe('repo');
  expect(projectFolderName('C:\\dev\\repo\\')).toBe('repo');
  expect(projectFolderName('repo')).toBe('repo');
  expect(projectFolderName('/')).toBe('/');
  const html = renderToStaticMarkup(createElement(UsageTables, {
    rows: [row, { ...row, project: '/other/repo', input: 110, cost: 1.5 }],
    money: new Intl.NumberFormat('en', { style: 'currency', currency: 'USD' }),
    mask: false,
  }));
  expect(html).toContain('title="/Users/demo/work/repo">repo</td><td>100</td><td>$0.50</td>');
  expect(html).toContain('title="/other/repo">repo</td><td>200</td><td>$1.50</td>');
  expect(html).not.toContain('>/Users/demo/work/repo<');
});

it('sums the rows after the twelfth in a last row, in every language', () => {
  const rows = Array.from({ length: 15 }, (_, i) => ({ ...row, project: `/work/p${i}`, input: 10_000 - i * 100,
    cost: i === 14 ? null : 1, price_source: i === 13 ? 'estimate' : 'list' })) as UsageRow[];
  const table = (list: UsageRow[], lang: typeof LANGS[number] = 'en') => {
    const t: TFn = (key, params) => translate(lang, key, params);
    const html = renderToStaticMarkup(createElement(I18nContext.Provider, { value: { lang, t } }, createElement(UsageTables, {
      rows: list, money: new Intl.NumberFormat('en', { style: 'currency', currency: 'USD' }), mask: false,
    })));
    return html.slice(html.lastIndexOf('<tbody>')).match(/<tr>.*?<\/tr>/g)!;
  };
  expect(table(rows.slice(0, 12))).toHaveLength(12);
  const shown = table(rows);
  expect(shown).toHaveLength(13);
  // Three projects of 8,890, 8,790 and 8,690 tokens; one has an estimated price, one has none.
  expect(shown[12]).toMatch(/<td>Other \(3\)<\/td><td>26\.4K<\/td><td[^>]*>≈ \$2\.00\+<\/td>/);
  for (const lang of LANGS) expect(table(rows, lang)[12]).toContain(translate(lang, 'usage.others', { n: 3 }));
  expect(new Set(LANGS.map(lang => translate(lang, 'usage.others', { n: 3 }))).size).toBe(LANGS.length);
});

it.each([false, true])('rolls unchanged usage past local midnight (hidden: %s)', async hidden => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date(2026, 11, 25, 23, 59, 50));
  const doc = Object.assign(new EventTarget(), { hidden: false });
  vi.stubGlobal('document', doc);
  vi.stubGlobal('window', Object.assign(new EventTarget(), { setTimeout, clearTimeout }));
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const read = vi.spyOn(api, 'getUsage').mockImplementation(async () => ({
    rows: [{ ...row, day: '2026-12-25' }], skipped: { oversized: 0, unparsable: 0, unreadable_files: 0 },
  }));
  let view: ReactTestRenderer;
  const lastDay = () => view.root.findByType('figure').findAllByType('span').at(-1)?.children;
  try {
    await act(async () => { view = create(createElement(UsageView)); });
    expect(lastDay()).toEqual(['12-25']);
    if (hidden) {
      doc.hidden = true;
      doc.dispatchEvent(new Event('visibilitychange'));
    }
    await act(async () => { await vi.advanceTimersByTimeAsync(35_000); });
    if (hidden) {
      expect(read).toHaveBeenCalledTimes(1);
      doc.hidden = false;
      await act(async () => { doc.dispatchEvent(new Event('visibilitychange')); });
    }
    expect(read).toHaveBeenCalledTimes(2);
    expect(lastDay()).toEqual(['12-26']);
    const latest = view.root.findByType('details').findAllByType('tr').at(-1)!;
    expect(latest.findByType('th').children).toEqual(['2026-12-26']);
    expect(latest.findByType('td').children).toEqual(['0']);
  } finally {
    await act(async () => view?.unmount());
    read.mockRestore();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it('preserves empty calendar days and all token categories in daily totals', () => {
  expect(dailyTokens([row, { ...row, day: '2026-12-02' }], 3, new Date(2026, 11, 4))).toEqual([
    { day: '2026-12-02', tokens: 100 },
    { day: '2026-12-03', tokens: 0 },
    { day: '2026-12-04', tokens: 100 },
  ]);
});
