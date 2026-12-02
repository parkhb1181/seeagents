import { SegmentedControl, InlineError, Button } from './common';
import { useEffect, useMemo, useState } from 'react';
import { Download } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import type { UsageRow } from '../types';
import { QuotaDetails } from './QuotaDetails';
import { useDashboard, useSettings } from '../state/app';
import { maskEmails, accountName, fmtCompact as compact } from '../lib/format';
import { Skeleton, StateCard } from './ui';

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

/** Tokens and API-equivalent cost from local logs, per day, model and project. */
export function UsageView() {
  const { t, lang } = useT();
  const dashboard = useDashboard();
  const { settings, pricesApplied } = useSettings();
  const paceAccounts = (dashboard.data?.accounts ?? []).filter((a) => a.enabled && a.window_paces?.length);
  const paces = paceAccounts.length > 0 && <section className="quota-usage" aria-label={t("quota.paces")}>
    <h3>{t("quota.paces")}</h3>
    {paceAccounts.map((a) => <details key={a.id} open><summary>{maskEmails(accountName(a), settings.privacy.mask)}</summary><QuotaDetails account={a} clock={settings.clock} pacesOnly /></details>)}
  </section>;
  const [days, setDays] = useState(30);
  const [attempt, retry] = useState(0);
  const [rows, setRows] = useState<UsageRow[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selectedDay, setSelectedDay] = useState<string | null>(null);
  useEffect(() => {
    let active = true;
    setRows(null);
    setError(null);
    api.getUsage(days).then(
      (data) => { if (active) setRows(data); },
      (e: unknown) => { if (active) setError(e instanceof Error ? e.message : String(e)); },
    );
    return () => { active = false; };
  }, [days, pricesApplied, attempt]);
  const money = useMemo(() => new Intl.NumberFormat(lang, { style: 'currency', currency: 'USD', maximumFractionDigits: 2 }), [lang]);
  const byDay = useMemo(() => dailyTokens(rows, days), [rows, days]);

  const { total, cost, unpriced, models, projects } = useMemo(() => {
    const list = rows ?? [];
    return { total: list.reduce((a, r) => a + tokensOf(r), 0), cost: list.reduce((a, r) => a + (r.cost ?? 0), 0),
      unpriced: list.some(r => r.cost == null), models: group(list, r => r.model), projects: group(list, r => r.project) };
  }, [rows]);

  const range = (
    <SegmentedControl label={t('usage.range')} group="group" value={days} onChange={setDays}
      options={[7, 30, 90].map(n => ({ value: n, label: t('usage.days', { n }) }))} />
  );
  if (error || !rows?.length) {
    return (
      <>
        <div className="library-toolbar">{range}</div>
        {paces}
        {error ? <InlineError>{t('common.failed', { msg: error })} <button type="button" className="link-btn" onClick={() => retry(n => n + 1)}>{t('common.retry')}</button></InlineError>
          : rows ? <StateCard title={t('usage.empty')} body={t('usage.emptyBody')} /> : <Skeleton lines={6} />}
      </>
    );
  }

  const max = Math.max(1, ...byDay.map((d) => d.tokens));
  const csv = () => {
    const head = 'day,provider,model,project,input,output,cache_write,cache_read,cost_usd,price_source';
    const body = rows.map((r) =>
      [csvText(r.day), csvText(r.provider), csvText(r.model), csvText(r.project), r.input, r.output, r.cache_write, r.cache_read, r.cost?.toFixed(4) ?? '', r.price_source ?? ''].join(','),
    );
    const blob = new Blob([[head, ...body].join('\n')], { type: 'text/csv' });
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = `seeagents-usage-${days}d.csv`;
    a.click();
    URL.revokeObjectURL(a.href);
  };
  const selectedIndex = byDay.findIndex(d => d.day === selectedDay);
  const selected = byDay[Math.max(0, selectedIndex)];

  return (
    <>
      <div className="library-toolbar">
        {range}
        <span className="grow" />
        <Button type="button" onClick={csv}>
          <Download size={14} aria-hidden="true" /> CSV
        </Button>
      </div>
      {paces}
      <div className="usage-tiles">
        <div className="usage-tile">
          <span className="muted small">{t('usage.tokens')}</span>
          <strong>{compact(total, lang)}</strong>
        </div>
        <div className="usage-tile">
          <span className="muted small">{t('usage.cost')}</span>
          <strong>{rows.some((r) => r.cost != null) ? money.format(cost) : "—"}</strong>
          {rows.some((r) => r.price_source === 'estimate') && <span className="muted small">{t('quota.estimated')}</span>}
          {rows.some((r) => r.price_source === 'custom') && <span className="muted small">{t('quota.custom')}</span>}
          {unpriced && <span className="muted small">{t('usage.unpriced')}</span>}
        </div>
      </div>
      <p className="muted small">{t('usage.costNote')}</p>
      <figure className="usage-chart" aria-label={t('usage.perDay')}>
        <figcaption className="small">
          {t('usage.perDay')}
          <span className="muted">
            {selectedIndex >= 0 ? ` · ${selected.day}: ${compact(selected.tokens, lang)}` : ''}
          </span>
        </figcaption>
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
        <details className="daily-values">
          <summary>{t('a11y.dailyValues')}</summary>
          <table className="usage-table">
            <thead><tr><th scope="col">{t('a11y.date')}</th><th scope="col">{t('usage.tokens')}</th></tr></thead>
            <tbody>{byDay.map(d => <tr key={d.day}><th scope="row">{d.day}</th><td>{d.tokens.toLocaleString(lang)}</td></tr>)}</tbody>
          </table>
        </details>
      </figure>
      <div className="usage-tables">
        {[
          { title: t('usage.byModel'), list: models },
          { title: t('usage.byProject'), list: projects },
        ].map(({ title, list }) => (
          <table key={title} className="usage-table">
            <caption>{title}</caption>
            <thead>
              <tr>
                <th scope="col">{title}</th>
                <th scope="col">{t('usage.tokens')}</th>
                <th scope="col">{t('usage.cost')}</th>
              </tr>
            </thead>
            <tbody>
              {list.slice(0, 12).map(([name, e]) => (
                <tr key={name}>
                  <td>{name}</td>
                  <td>{compact(e.tokens, lang)}</td>
                  <td title={e.estimated ? t("quota.estimated") : e.custom ? t("quota.custom") : undefined}>{e.estimated ? "≈ " : ""}{e.priced ? money.format(e.cost) : e.cost > 0 ? `${money.format(e.cost)}+` : '—'}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ))}
      </div>
    </>
  );
}
