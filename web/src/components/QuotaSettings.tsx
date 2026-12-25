import { Button, IconButton } from './common';
import { useState, type FormEvent } from 'react';
import { Trash2 } from 'lucide-react';
import { useT } from '../i18n';
import { useFieldDraft } from '../lib/fieldDraft';
import type { PriceOverride } from '../types';
import './quota.css';

export function parseLevels(value: string): number[] | null {
  const parts = value.split(',').map((v) => v.trim());
  if (!value.trim()) return [];
  if (parts.length > 4 || parts.some((v) => !/^\d+$/.test(v) || Number(v) < 1 || Number(v) > 90)) return null;
  return [...new Set(parts.map(Number))].sort((a, b) => b - a);
}

export function ThresholdEditor({ levels, save }: { levels: number[]; save: (levels: number[]) => void }) {
  const { t } = useT();
  const { draft, edit, finish } = useFieldDraft(levels.join(', '));
  const parsed = parseLevels(draft);
  return <form className="quota-editor" onSubmit={(e) => { e.preventDefault(); if (parsed && finish()) save(parsed); }}>
    <label>{t('quota.threshold')}<input className="input" value={draft} onChange={(e) => edit(e.target.value)} placeholder="20, 10" /></label>
    <span className="muted small">{t('quota.thresholdHelp')}</span>
    <Button disabled={parsed === null} type="submit">{t('quota.save')}</Button>
  </form>;
}

export function PriceEditor({ prices, save }: { prices: PriceOverride[]; save: (prices: PriceOverride[]) => void }) {
  const { t } = useT();
  const [draft, setDraft] = useState({ model: '', input: '', output: '', cacheWrite: '', cacheRead: '' });
  const number = (s: string) => s.trim() === '' ? null : Number(s);
  const submit = (e: FormEvent) => {
    e.preventDefault();
    const model = draft.model.trim();
    const input = number(draft.input), output = number(draft.output);
    if (!model || input == null || output == null) return;
    save([...prices.filter((p) => p.model.toLowerCase() !== model.toLowerCase()), { model, input, output, cacheWrite: number(draft.cacheWrite), cacheRead: number(draft.cacheRead) }]);
    setDraft({ model: '', input: '', output: '', cacheWrite: '', cacheRead: '' });
  };
  return <div className="quota-editor">
    <h3>{t('quota.prices')}</h3><p className="muted small">{t('quota.priceHelp')}</p>
    <ul>{prices.map((p, i) => <li key={i}>
      <span>{p.model}: ${p.input} / ${p.output} {p.cacheWrite != null || p.cacheRead != null ? ` · ${p.cacheWrite ?? p.input} / ${p.cacheRead ?? p.input}` : ''}</span>
      <IconButton label={t('quota.remove', { model: p.model })} tooltip="none" onClick={() => save(prices.filter((_, j) => j !== i))}><Trash2 size={14}/></IconButton>
    </li>)}</ul>
    <form onSubmit={submit}>
      <label>{t('quota.model')}<input className="input" required maxLength={80} value={draft.model} onChange={(e) => setDraft({ ...draft, model: e.target.value })} /></label>
      {(['input', 'output', 'cacheWrite', 'cacheRead'] as const).map((key) => <label key={key}>{t(`quota.${key}`)}
        <input className="input" type="number" min={0} max={10000} step="any" required={key === 'input' || key === 'output'} value={draft[key]} onChange={(e) => setDraft({ ...draft, [key]: e.target.value })} />
      </label>)}
      <Button type="submit" disabled={prices.length >= 40 && !prices.some((p) => p.model.toLowerCase() === draft.model.trim().toLowerCase())}>{t('quota.save')}</Button>
    </form>
  </div>;
}
