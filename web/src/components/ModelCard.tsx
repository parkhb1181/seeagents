import { AnchoredPopover, IconButton, SegmentedControl } from './common';
import { useEffect, useId, useState, type CSSProperties } from 'react';
import { ChevronDown, RotateCcw, Zap } from 'lucide-react';
import { useT, type TFn, type TKey } from '../i18n';
import type { FastTier, ProviderModels } from '../types';

function isUltraFast(tier: FastTier): boolean {
  return /ultra/i.test(tier.id) || /ultra/i.test(tier.name);
}

/**
 * A slug that names a model and its level (Antigravity's `gemini-4-neon-high`) as the
 * picker shows it: the listed model and the effort. Null when the list has no such model.
 */
export function fromSlug(list: ProviderModels, slug: string | null | undefined): { model: string; effort: string } | null {
  if (!slug) return null;
  for (const m of list.models) {
    if (m.id === slug) return { model: m.id, effort: '' };
    const level = slug.startsWith(`${m.id}-`) ? slug.slice(m.id.length + 1) : '';
    if (level && m.efforts.includes(level)) return { model: m.id, effort: level };
  }
  return null;
}

/**
 * The model and effort a session runs with, as the picker lists them. Antigravity
 * names both in one slug; Claude's transcript names the full model id
 * (`claude-haiku-4-5-20251001`), which the picker offers by its alias (`haiku`).
 * Anything else stays as the session reported it.
 */
export function sessionPick(list: ProviderModels | null, provider: string, model: string | null | undefined, effort: string | null | undefined): { model: string; effort: string } {
  const raw = { model: model ?? '', effort: effort ?? '' };
  if (!list || !model) return raw;
  if (provider === 'antigravity') {
    const slug = fromSlug(list, model);
    return slug ? { model: slug.model, effort: slug.effort || raw.effort } : raw;
  }
  if (list.models.some((m) => m.id === model)) return raw;
  if (provider === 'claude') {
    const words = model.toLowerCase().split(/[-_.\s]+/);
    const alias = list.models.find((m) => words.includes(m.id.toLowerCase()));
    if (alias) return { model: alias.id, effort: raw.effort };
  }
  return raw;
}

/**
 * The model, effort and fast mode a new session was started with, kept as its
 * composer choice: the chips show them and the next messages resume with them
 * (a Claude transcript does not record the effort). Null when all were defaults.
 */
export function startChoice(pick: Partial<ModelPick>): Partial<ModelPick> | null {
  const kept = Object.fromEntries(Object.entries(pick).filter(([, v]) => typeof v === 'string' && v.trim())) as Partial<ModelPick>;
  return Object.keys(kept).length ? kept : null;
}

/** A reasoning effort by its localized name; one this app does not know keeps the provider's name. */
export function effortLabel(t: TFn, effort: string): string {
  const key = `composer.effortLevels.${effort}` as TKey;
  const name = t(key);
  return name === key ? effort : name;
}

export interface ModelPick {
  model: string;
  effort: string;
  fast: string;
}

/** Empty model-specific lists inherit the provider's levels. */
export function modelEfforts(list: ProviderModels, modelId: string): string[] {
  const levels = list.models.find((m) => m.id === modelId)?.efforts;
  return levels?.length ? levels : list.efforts;
}

export function ModelCard({
  list,
  current,
  chosen,
  onChange,
  onReset,
  openSignal = 0,
  inline = false,
  canReset,
  showFast = true,
  sessionModel,
  includeDefault = false,
}: {
  list: ProviderModels;
  /** What will be used: chosen values, else the session's, else the CLI default. */
  current: ModelPick;
  /** Only what the user picked here (empty = not chosen). */
  chosen: ModelPick;
  onChange: (next: Partial<ModelPick>) => void;
  onReset: () => void;
  /** Bumped by `/model` and `/effort` to open the card. */
  openSignal?: number;
  /** Display the controls inside a settings panel or an existing popover. */
  inline?: boolean;
  canReset?: boolean;
  showFast?: boolean;
  sessionModel?: { id: string; label: string };
  includeDefault?: boolean;
}) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const modelInput = useId();
  useEffect(() => {
    if (openSignal > 0) setOpen(true);
  }, [openSignal]);

  const model = list.models.find(m => m.id === current.model);
  const efforts = modelEfforts(list, current.model);
  const tiers = model?.fast.length ? model.fast : list.fast;
  const tier = tiers.find(x => x.id === current.fast);
  const ultra = tier && isUltraFast(tier);
  const selectedEffort = efforts.includes(current.effort) ? current.effort
    : list.default_effort && efforts.includes(list.default_effort) ? list.default_effort : current.effort;
  const stops = includeDefault ? ['', ...efforts] : efforts;
  const displayedEffort = includeDefault ? chosen.effort : selectedEffort;
  const stopIndex = stops.indexOf(displayedEffort);
  const selectStop = (index: number) => {
    const effort = stops[index];
    if (effort !== undefined && effort !== chosen.effort) onChange({ effort });
  };
  const showEffort = Boolean(selectedEffort) || efforts.length > 0;
  const effortName = (e: string) => e ? effortLabel(t, e) : t('composer.modelDefault');
  const cliModel = list.models.find(m => m.id === list.default_model)?.label || list.default_model;
  const inherited = sessionModel ? t('composer.sessionModel', { model: sessionModel.label })
    : cliModel ? t('composer.cliModel', { model: cliModel }) : t('composer.runtimeModel');
  const modelName = chosen.model ? model?.label || current.model : sessionModel?.label || cliModel || t('composer.runtimeModel');
  const modelSummary = [chosen.model ? modelName : inherited, selectedEffort && effortName(selectedEffort)].filter(Boolean).join(' · ');
  const inheritedEffort = list.default_effort && efforts.includes(list.default_effort) ? list.default_effort : '';
  const effortDefault = inheritedEffort ? t('composer.defaultEffort', { effort: effortName(inheritedEffort) }) : t('composer.runtimeModel');
  const changed = canReset ?? Boolean(chosen.model || chosen.effort || chosen.fast);
  const selectModel = (id: string) => {
    const nextId = id || sessionModel?.id || list.default_model || '';
    const nextModel = list.models.find(m => m.id === nextId);
    const nextTiers = nextModel?.fast.length ? nextModel.fast : list.fast;
    onChange({
      model: id,
      ...(modelEfforts(list, nextId).includes(current.effort) ? {} : { effort: '' }),
      ...(showFast && !nextTiers.some(x => x.id === current.fast) ? { fast: '' } : {}),
    });
  };

  const controls = (
    <div className={inline ? 'model-card model-card-inline' : 'model-card'} role={inline ? 'group' : 'dialog'}
      tabIndex={-1} aria-label={t('composer.model')}>
      <div className="mc-field">
        <div className="mc-heading">
          <label htmlFor={modelInput}>{t('composer.model')}</label>
          <IconButton label={t('composer.reset')} disabled={!changed} onClick={onReset}><RotateCcw size={13} /></IconButton>
        </div>
        <div className="mc-select">
          <select id={modelInput} className="mc-model" value={chosen.model}
            onChange={event => selectModel(event.currentTarget.value)}>
            <option value="">{inherited}</option>
            {chosen.model && !model && <option value={chosen.model}>{chosen.model}</option>}
            {list.models.map(m => <option key={m.id} value={m.id}>{m.label}</option>)}
          </select>
          <ChevronDown size={15} aria-hidden="true" />
        </div>
      </div>
      {efforts.length > 0 && <div className="mc-field">
        <span className="mc-caption">{t('composer.effort')}{includeDefault && !chosen.effort && ` · ${effortDefault}`}</span>
        <div className="mc-effort-picker" style={{
          '--effort-steps': stops.length,
          '--step-inset': `${50 / stops.length}%`,
          '--fill': `${stops.length > 1 ? 100 * Math.max(0, stopIndex) / (stops.length - 1) : 0}%`,
        } as CSSProperties}>
          <input type="range" className={stopIndex < 0 ? 'mc-slider unselected' : 'mc-slider'}
            min={0} max={stops.length - 1} step={1} value={Math.max(0, stopIndex)}
            aria-label={t('composer.effort')} aria-valuetext={displayedEffort ? effortName(displayedEffort) : effortDefault}
            onChange={event => selectStop(Number(event.currentTarget.value))}
            onClick={event => selectStop(Number(event.currentTarget.value))}
            onKeyDown={event => {
              if (stopIndex >= 0 || !['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End'].includes(event.key)) return;
              event.preventDefault();
              selectStop(event.key === 'End' ? stops.length - 1 : 0);
            }} />
          <div className="mc-ticks">
            {stops.map((effort, index) => <button key={effort} type="button" tabIndex={-1}
              className={index === stopIndex ? 'on' : undefined}
              onClick={() => selectStop(index)}>{effortName(effort)}</button>)}
          </div>
        </div>
      </div>}
      {showFast && tiers.length > 0 && <div className="mc-field">
        <span className="mc-caption">{t('composer.responseSpeed')}</span>
        <SegmentedControl group="radiogroup" label={t('composer.responseSpeed')} value={current.fast}
          options={[{ value: '', label: t('composer.standardSpeed') }, ...tiers.map(x => ({
            value: x.id, title: x.description,
            label: isUltraFast(x) ? <><Zap size={12} className="mc-ultra-bolt" aria-hidden="true" />{x.name}</> : x.name,
          }))]}
          onChange={fast => onChange({ fast })} />
      </div>}
    </div>
  );
  if (inline) return controls;

  return (
    <AnchoredPopover className="model-card-wrap" open={open} onClose={() => setOpen(false)}>
      <button
        type="button"
        className="foot-pick"
        aria-haspopup="dialog"
        aria-expanded={open}
        title={modelSummary}
        aria-label={tier ? `${modelSummary} · ${t(ultra ? 'composer.fastUltra' : 'composer.fast')}` : modelSummary}
        onClick={() => {
          setOpen((v) => !v);
        }}
      >
        {tiers.length > 0 && <Zap size={12} className={ultra ? 'fast-on mc-ultra-bolt' : tier ? 'fast-on' : 'fast-off'} aria-hidden="true" />}
        <span className="model-label">{modelName}</span>
        {showEffort && selectedEffort && <span className="model-effort-label">{effortName(selectedEffort)}</span>}
      </button>
      {open && controls}
    </AnchoredPopover>
  );
}
