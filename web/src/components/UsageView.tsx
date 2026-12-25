import { SegmentedControl, InlineError, Button } from './common';
import { useMemo, useState } from 'react';
import { Download } from 'lucide-react';
import { api } from '../api';
import { downloadBlob } from '../lib/actions';
import { usePoll } from '../lib/poll';
import { shareSnapshot } from '../lib/share';
import { useT } from '../i18n';
import type { UsageRow } from '../types';
import { QuotaDetails, syncErrorText, syncTimeText } from './QuotaDetails';
import { useDashboard, useSettings } from '../state/app';
import { accountInUse, allQuotaFailed, maskEmail, maskEmails, accountName, fmtCompact as compact, numberFormat } from '../lib/format';
import { ProviderMark, Skeleton, SlowSkeleton, StateCard } from './ui';

const tokensOf = (r: UsageRow) => r.input + r.output + r.cache_write + r.cache_read;

function group(rows: UsageRow[], key: (r: UsageRow) => string) {
  const m = new Map<string, { tokens: number; cost: number; priced: boolean; estimated: boolean; custom: boolean; output: number }>();
  for (const r of rows) {
    const k = key(r);
    const e = m.get(k) ?? { tokens: 0, cost: 0, priced: true, estimated: false, custom: false, output: 0 };
    e.tokens += tokensOf(r);
    e.output += r.output;
    e.estimated ||= r.price_source === "estimate";
    e.custom ||= r.price_source === "custom";
    if (r.cost == null) e.priced = false;
    else e.cost += r.cost;
    m.set(k, e);
  }
  return [...m.entries()].sort((a, b) => b[1].tokens - a[1].tokens);
}

export function dailyTokens(rows: UsageRow[] | null, days: number, today = new Date()) {
  if (!rows) return [];
  const m = new Map<string, number>();
  for (const r of rows) m.set(r.day, (m.get(r.day) ?? 0) + tokensOf(r));
  // Every day of the range, oldest first, empty days included.
  const out: { day: string; tokens: number }[] = [];
  for (let i = days - 1; i >= 0; i--) {
    const d = new Date(today);
    d.setDate(today.getDate() - i);
    const key = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
    out.push({ day: key, tokens: m.get(key) ?? 0 });
  }
  return out;
}

/** Quote CSV delimiters and keep spreadsheet formulas in text cells inert. */
export function csvText(value: string): string {
  const text = /^[\t\r\n]|^\s*[=+@-]/u.test(value) ? `'${value}` : value;
  return /[",\r\n]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

/** Only the display label is shortened; grouping, CSV and tooltips keep the original key. */
export function projectFolderName(project: string): string {
  return project.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || project;
}

function CurrentQuotaSection() {
  const { t, lang } = useT();
  const dashboard = useDashboard();
  const { settings } = useSettings();
  const accounts = (dashboard.data?.accounts ?? []).filter(accountInUse);
  const mask = settings.privacy.mask;
  return (
    <section className="usage-section quota-usage" aria-labelledby="usage-quota-title">
      <header className="usage-section-head">
        <div>
          <h2 id="usage-quota-title">{t('usage.currentQuota')}</h2>
          <p className="muted small">{t('usage.currentQuotaNote')}</p>
        </div>
      </header>
      {dashboard.error && <InlineError>{t('common.failed', { msg: dashboard.error.message })} <button type="button" className="link-btn" onClick={dashboard.refresh}>{t('common.retry')}</button></InlineError>}
      {allQuotaFailed(accounts) && <p className="muted small" role="status">{t('acct.allFailed')}</p>}
      {!dashboard.data ? !dashboard.error && <Skeleton lines={3} /> : accounts.length === 0 ? (
        <p className="muted small">{t('usage.noActiveAccounts')}</p>
      ) : (
        <div className="quota-account-grid">
          {accounts.map(a => {
            const name = maskEmails(accountName(a), mask);
            const plan = a.plan && !name.toLowerCase().includes(a.plan.toLowerCase()) ? a.plan : '';
            const email = maskEmail(a.email, mask);
            return <article key={a.id} className="quota-account">
              <header className="quota-account-head">
                <div className="acct-id">
                  <ProviderMark provider={a.provider} size={16} title={a.provider_name} />
                  <div className="quota-account-identity">
                    <h3 className="acct-name" title={email && email !== name ? `${name} · ${email}` : name}>{name}</h3>
                    {plan && <span className="acct-plan">{plan}</span>}
                  </div>
                </div>
                <span className="muted small">
                  {a.last_error && <span className="quota-sync-warning" title={syncErrorText(a.last_error, t, mask)}>{t('usage.syncFailed')} · </span>}
                  {syncTimeText(a, t, lang)}{a.last_error && ` · ${syncErrorText(a.last_error, t, mask)}`}
                </span>
              </header>
              <QuotaDetails account={a} clock={settings.clock} compact />
            </article>;
          })}
        </div>
      )}
    </section>
  );
}

const TABLE_ROWS = 12;

/** The largest groups, and all the others as one sum so that a table adds up to the total. */
function topGroups(rows: UsageRow[], key: (r: UsageRow) => string) {
  const all = group(rows, key);
  const list = all.slice(0, TABLE_ROWS);
  const top = new Set(list.map(([name]) => name));
  return { list, hidden: all.length - list.length, others: group(rows.filter(r => !top.has(key(r))), () => '')[0]?.[1] };
}

export function UsageTables({ rows, money, mask }: { rows: UsageRow[]; money: Intl.NumberFormat; mask: boolean }) {
  const { t, lang } = useT();
  const models = useMemo(() => topGroups(rows, r => r.model), [rows]);
  const projects = useMemo(() => topGroups(rows, r => r.project), [rows]);
  const numbers = (e: ReturnType<typeof group>[number][1]) => <>
    <td>{compact(e.tokens, lang)}</td>
    <td title={e.estimated ? t("quota.estimated") : e.custom ? t("quota.custom") : undefined}>{e.estimated ? "≈ " : ""}{e.priced ? money.format(e.cost) : e.cost > 0 ? `${money.format(e.cost)}+` : '—'}</td>
  </>;
  return (
    <div className="usage-tables">
      {[
        { title: t('usage.byModel'), ...models, project: false },
        { title: t('usage.byProject'), ...projects, project: true },
      ].map(({ title, list, hidden, others, project }) => (
        <div key={title} className="usage-table-card">
          <table className="usage-table">
            <caption>{title}</caption>
            <thead>
              <tr>
                <th scope="col">{title}</th>
                <th scope="col">{t('usage.tokens')}</th>
                <th scope="col">{t('usage.cost')}</th>
              </tr>
            </thead>
            <tbody>
              {list.map(([name, e]) => (
                <tr key={name}>
                  <td title={project ? maskEmails(name, mask) : undefined}>{project ? maskEmails(projectFolderName(name), mask) : name}</td>
                  {numbers(e)}
                </tr>
              ))}
              {others && <tr><td>{t('usage.others', { n: hidden })}</td>{numbers(others)}</tr>}
            </tbody>
          </table>
        </div>
      ))}
    </div>
  );
}

/** Tokens and API-equivalent cost from local logs, per day, model and project. */
function UsageStatistics() {
  const { t, lang } = useT();
  const { settings, pricesApplied } = useSettings();
  const [days, setDays] = useState(30);
  const [selectedDay, setSelectedDay] = useState<string | null>(null);
  const { data, error, refresh } = usePoll(async signal => ({
    ...await api.getUsage(days, signal), today: new Date().setHours(0, 0, 0, 0),
  }), 30_000, {
    key: JSON.stringify([days, pricesApplied]), pauseWhenHidden: true, share: shareSnapshot,
  });
  const rows = data?.rows ?? null;
  const skipped = data?.skipped;
  const count = skipped ? skipped.oversized + skipped.unparsable + skipped.unreadable_files : 0;
  const notice = count > 0 ? t('usage.partial', { n: count }) : '';
  const money = useMemo(() => new Intl.NumberFormat(lang, { style: 'currency', currency: 'USD', maximumFractionDigits: 2 }), [lang]);
  const today = data?.today;
  const byDay = useMemo(() => dailyTokens(rows, days, new Date(today ?? Date.now())), [rows, days, today]);

  const { total, cost, unpriced } = useMemo(() => {
    const list = rows ?? [];
    return { total: list.reduce((a, r) => a + tokensOf(r), 0), cost: list.reduce((a, r) => a + (r.cost ?? 0), 0),
      unpriced: list.some(r => r.cost == null) };
  }, [rows]);

  const range = (
    <SegmentedControl label={t('usage.range')} group="group" value={days} onChange={n => {
      if (n === days) return;
      setDays(n);
      setSelectedDay(null);
    }} options={[7, 30, 90].map(n => ({ value: n, label: t('usage.days', { n }) }))} />
  );
  const max = Math.max(1, ...byDay.map((d) => d.tokens));
  const csv = () => {
    if (!rows?.length) return;
    const head = 'day,provider,model,project,input,output,cache_write,cache_read,cost_usd,price_source';
    const body = rows.map((r) =>
      [csvText(r.day), csvText(r.provider), csvText(r.model), csvText(r.project), r.input, r.output, r.cache_write, r.cache_read, r.cost?.toFixed(4) ?? '', r.price_source ?? ''].join(','),
    );
    const blob = new Blob([notice ? `# ${notice}\n` : '', [head, ...body].join('\n')], { type: 'text/csv' });
    downloadBlob(blob, `seeagents-usage-${days}d.csv`);
  };
  const selectedIndex = byDay.findIndex(d => d.day === selectedDay);
  const selected = byDay[Math.max(0, selectedIndex)];

  return (
    <section className="usage-section usage-statistics" aria-labelledby="usage-statistics-title">
      <header className="usage-section-head">
        <h2 id="usage-statistics-title">{t('usage.statistics')}</h2>
        <div className="library-toolbar">
          {range}
          <Button type="button" onClick={csv} disabled={!rows?.length}>
            <Download size={14} aria-hidden="true" /> CSV
          </Button>
        </div>
      </header>
      {error && <InlineError>{t('common.failed', { msg: error.message })} <button type="button" className="link-btn" onClick={refresh}>{t('common.retry')}</button></InlineError>}
      {notice && <p role="status" className="small">{notice}</p>}
      {!rows && !error && <SlowSkeleton lines={6} />}
      {rows && (!rows.length ? <StateCard title={t('usage.empty')} body={t('usage.emptyBody')} /> : <>
        <div className="usage-tiles">
          <div className="usage-tile">
            <span className="muted small">{t('usage.tokens')}</span>
            <strong>{numberFormat(lang).format(total)}</strong>
          </div>
          <div className="usage-tile">
            <span className="muted small">{t('usage.cost')}</span>
            <strong>{rows.some((r) => r.cost != null) ? money.format(cost) : "—"}</strong>
            {rows.some((r) => r.price_source === 'estimate') && <span className="muted small">{t('quota.estimated')}</span>}
            {rows.some((r) => r.price_source === 'custom') && <span className="muted small">{t('quota.custom')}</span>}
            {unpriced && <span className="muted small">{t('usage.unpriced')}</span>}
          </div>
        </div>
        <p className="usage-cost-note muted small">{t('usage.costNote')}</p>
        <figure className="usage-chart" aria-label={t('usage.perDay')}>
          <figcaption>
            {t('usage.perDay')}
            <span className="muted">
              {selectedIndex >= 0 ? ` · ${selected.day}: ${numberFormat(lang).format(selected.tokens)}` : ''}
            </span>
          </figcaption>
          <div className="usage-plot">
            <div className="usage-y-axis muted small" aria-hidden="true"><span>{compact(max, lang)}</span><span>0</span></div>
            <div className="usage-bars">
              <input type="range" className="usage-day-picker" aria-label={t('usage.perDay')}
                min={0} max={byDay.length - 1} value={Math.max(0, selectedIndex)}
                aria-valuetext={`${selected.day} · ${selected.tokens.toLocaleString(lang)} ${t('usage.tokens')}`}
                onFocus={() => setSelectedDay(selected.day)} onBlur={() => setSelectedDay(null)}
                onChange={event => setSelectedDay(byDay[event.currentTarget.valueAsNumber].day)}
                onPointerMove={event => {
                  if (event.pointerType !== 'mouse' || event.buttons) return;
                  const rect = event.currentTarget.getBoundingClientRect();
                  const index = Math.floor((event.clientX - rect.left) / rect.width * byDay.length);
                  setSelectedDay(byDay[Math.max(0, Math.min(index, byDay.length - 1))].day);
                }}
                onPointerLeave={event => { if (document.activeElement !== event.currentTarget) setSelectedDay(null); }}
              />
              {byDay.map((d) => (
                <div key={d.day} className="usage-slot" aria-hidden="true">
                  <div className={`usage-bar${selectedDay === d.day ? ' on' : ''}`} style={{ height: `${(d.tokens / max) * 100}%` }} />
                </div>
              ))}
            </div>
            <div className="usage-axis muted small">
              <span>{byDay[0]?.day.slice(5)}</span>
              <span>{byDay[byDay.length - 1]?.day.slice(5)}</span>
            </div>
          </div>
          <details className="daily-values">
            <summary>{t('a11y.dailyValues')}</summary>
            <table className="usage-table">
              <thead><tr><th scope="col">{t('a11y.date')}</th><th scope="col">{t('usage.tokens')}</th></tr></thead>
              <tbody>{byDay.map(d => <tr key={d.day}><th scope="row">{d.day}</th><td>{d.tokens.toLocaleString(lang)}</td></tr>)}</tbody>
            </table>
          </details>
        </figure>
        <UsageTables rows={rows} money={money} mask={settings.privacy.mask} />
      </>)}
    </section>
  );
}

export function UsageView() {
  return (
    <div className="usage-page">
      <CurrentQuotaSection />
      <UsageStatistics />
    </div>
  );
}
