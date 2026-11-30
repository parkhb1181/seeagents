import { useEffect, useMemo, useState } from 'react';
import { Download } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import type { UsageRow } from '../types';
import { Skeleton, StateCard } from './ui';

const tokensOf = (r: UsageRow) => r.input + r.output + r.cache_write + r.cache_read;

function compact(n: number, lang: string): string {
  return new Intl.NumberFormat(lang, { notation: 'compact', maximumFractionDigits: 1 }).format(n);
}

function group(rows: UsageRow[], key: (r: UsageRow) => string) {
  const m = new Map<string, { tokens: number; cost: number; priced: boolean; output: number }>();
  for (const r of rows) {
    const k = key(r);
    const e = m.get(k) ?? { tokens: 0, cost: 0, priced: true, output: 0 };
    e.tokens += tokensOf(r);
    e.output += r.output;
    if (r.cost == null) e.priced = false;
    else e.cost += r.cost;
    m.set(k, e);
  }
  return [...m.entries()].sort((a, b) => b[1].tokens - a[1].tokens);
}

/** Tokens and API-equivalent cost from local logs, per day, model and project. */
export function UsageView() {
  const { t, lang } = useT();
  const [days, setDays] = useState(30);
  const [rows, setRows] = useState<UsageRow[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [hover, setHover] = useState<string | null>(null);
  useEffect(() => {
    setRows(null);
    api.getUsage(days).then(setRows, (e: unknown) => setError(e instanceof Error ? e.message : String(e)));
  }, [days]);
  const money = useMemo(() => new Intl.NumberFormat(lang, { style: 'currency', currency: 'USD', maximumFractionDigits: 2 }), [lang]);
  const byDay = useMemo(() => {
    if (!rows) return [];
    const m = new Map<string, number>();
    for (const r of rows) m.set(r.day, (m.get(r.day) ?? 0) + tokensOf(r));
    // Every day of the range, oldest first, empty days included.
    const out: { day: string; tokens: number }[] = [];
    for (let i = days - 1; i >= 0; i--) {
      const d = new Date(Date.now() - i * 86_400_000);
      const key = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
      out.push({ day: key, tokens: m.get(key) ?? 0 });
    }
    return out;
  }, [rows, days]);

  if (error) return <p className="inline-error" role="alert">{t('common.failed', { msg: error })}</p>;
  if (!rows) return <Skeleton lines={6} />;
  if (rows.length === 0) return <StateCard title={t('usage.empty')} body={t('usage.emptyBody')} />;

  const total = rows.reduce((a, r) => a + tokensOf(r), 0);
  const cost = rows.reduce((a, r) => a + (r.cost ?? 0), 0);
  const unpriced = rows.some((r) => r.cost == null);
  const max = Math.max(1, ...byDay.map((d) => d.tokens));
  const models = group(rows, (r) => r.model);
  const projects = group(rows, (r) => r.project);
  const csv = () => {
    const head = 'day,provider,model,project,input,output,cache_write,cache_read,cost_usd';
    const esc = (s: string) => (/[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s);
    const body = rows.map((r) =>
      [r.day, r.provider, esc(r.model), esc(r.project), r.input, r.output, r.cache_write, r.cache_read, r.cost?.toFixed(4) ?? ''].join(','),
    );
    const blob = new Blob([[head, ...body].join('\n')], { type: 'text/csv' });
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = `seeagents-usage-${days}d.csv`;
    a.click();
    URL.revokeObjectURL(a.href);
  };
  const hovered = byDay.find((d) => d.day === hover);

  return (
    <>
      <div className="library-toolbar">
        <div className="segmented field" role="group" aria-label={t('usage.range')}>
          {[7, 30, 90].map((n) => (
            <button key={n} type="button" className={`seg${days === n ? ' on' : ''}`} aria-pressed={days === n} onClick={() => setDays(n)}>
              {t('usage.days', { n })}
            </button>
          ))}
        </div>
        <span className="grow" />
        <button type="button" className="btn" onClick={csv}>
          <Download size={14} aria-hidden="true" /> CSV
        </button>
      </div>
      <div className="usage-tiles">
        <div className="usage-tile">
          <span className="muted small">{t('usage.tokens')}</span>
          <strong>{compact(total, lang)}</strong>
        </div>
        <div className="usage-tile">
          <span className="muted small">{t('usage.cost')}</span>
          <strong>{money.format(cost)}</strong>
          {unpriced && <span className="muted small">{t('usage.unpriced')}</span>}
        </div>
      </div>
      <p className="muted small">{t('usage.costNote')}</p>
      <figure className="usage-chart" aria-label={t('usage.perDay')}>
        <figcaption className="small">
          {t('usage.perDay')}
          <span className="muted">
            {hovered ? ` · ${hovered.day}: ${compact(hovered.tokens, lang)}` : ''}
          </span>
        </figcaption>
        <div className="usage-bars" onMouseLeave={() => setHover(null)}>
          {byDay.map((d) => (
            <div
              key={d.day}
              className="usage-slot"
              onMouseEnter={() => setHover(d.day)}
              title={`${d.day}: ${compact(d.tokens, lang)}`}
            >
              <div className={`usage-bar${hover === d.day ? ' on' : ''}`} style={{ height: `${(d.tokens / max) * 100}%` }} />
            </div>
          ))}
        </div>
        <div className="usage-axis muted small">
          <span>{byDay[0]?.day.slice(5)}</span>
          <span>{byDay[byDay.length - 1]?.day.slice(5)}</span>
        </div>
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
                  <td>{e.priced ? money.format(e.cost) : e.cost > 0 ? `${money.format(e.cost)}+` : '—'}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ))}
      </div>
    </>
  );
}
