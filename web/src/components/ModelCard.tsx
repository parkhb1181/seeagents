import { AnchoredPopover, IconButton } from './common';
import { useEffect, useRef, useState, type CSSProperties } from 'react';
import type { TFn } from '../i18n';
import { ChevronLeft, ChevronRight, RotateCcw, Zap } from 'lucide-react';
import { useT, type TKey } from '../i18n';
import type { FastTier, ProviderModels } from '../types';

/** Short name for a fast tier: Claude `fast` / Codex `priority` = fast, `ultrafast` = ultra fast. */
function fastName(t: TFn, tier: FastTier | undefined): string {
  if (!tier) return t('composer.fastOff');
  if (/ultra/i.test(tier.id) || /ultra/i.test(tier.name)) return t('composer.fastUltra');
  return t('composer.fast');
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

/** The first and last label centers bound the thumb's travel, not the card edges.
 * An unavailable effort uses a supported CLI default, or has no selected stop. */
export function effortSliderState(efforts: readonly string[], effort: string, defaultEffort: string | null) {
  const currentIndex = efforts.indexOf(effort);
  const index = currentIndex >= 0 ? currentIndex : defaultEffort ? efforts.indexOf(defaultEffort) : -1;
  const count = efforts.length;
  return {
    index,
    value: Math.max(0, index),
    inset: count > 0 ? 50 / count : 0,
    fill: count > 1 && index >= 0 ? 100 * index / (count - 1) : 0,
  };
}

/**
 * Model, effort and fast mode on one card. The effort is a thin bar you drag (or move
 * with the arrow keys); the model opens a list; the bolt cycles off → fast tiers.
 */
export function ModelCard({
  list,
  current,
  chosen,
  onChange,
  onReset,
  openSignal = 0,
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
}) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const [view, setView] = useState<'main' | 'models'>('main');
  useEffect(() => {
    if (openSignal > 0) {
      setOpen(true);
      setView('main');
    }
  }, [openSignal]);

  const model = list.models.find((m) => m.id === current.model);
  const efforts = modelEfforts(list, current.model);
  const tiers: FastTier[] = model?.fast.length ? model.fast : list.fast;
  const slider = effortSliderState(efforts, current.effort, list.default_effort);
  const selectedEffort = efforts[slider.index] ?? current.effort;
  const showEffort = Boolean(selectedEffort) || efforts.length > 0;
  const selectEffort = (index: number) => {
    const next = efforts[index];
    if (next && next !== current.effort) onChange({ effort: next });
  };
  const tier = tiers.find((x) => x.id === current.fast);
  const effortName = (e: string) => (e ? effortLabel(t, e) : t('composer.modelDefault'));
  const modelName = model?.label ?? (current.model || t('composer.modelDefault'));

  const cycleFast = () => {
    const i = tiers.findIndex((x) => x.id === current.fast);
    const next = i + 1 < tiers.length ? tiers[i + 1].id : '';
    onChange({ fast: next });
  };
  const card = useRef<HTMLDivElement>(null);
  const previousView = useRef(view);
  useEffect(() => {
    if (open && previousView.current !== view) {
      card.current?.querySelector<HTMLButtonElement>(view === 'models' ? '.mc-back' : '.mc-model')?.focus();
    }
    previousView.current = view;
  }, [open, view]);
  const changed = Boolean(chosen.model || chosen.effort || chosen.fast);

  return (
    <AnchoredPopover className="model-card-wrap" open={open} onClose={() => setOpen(false)}>
      <button
        type="button"
        className="foot-pick"
        aria-haspopup="dialog"
        aria-expanded={open}
        title={showEffort ? `${modelName} · ${effortName(selectedEffort)}` : modelName}
        onClick={() => {
          setOpen((v) => !v);
          setView('main');
        }}
      >
        {tiers.length > 0 && <Zap size={12} className={tier ? 'fast-on' : 'fast-off'} aria-hidden="true" />}
        {tier && <span className="sr-only">{fastName(t, tier)}</span>}
        <span className="model-label">{modelName}</span>
        {showEffort && <span className="model-effort-label">{effortName(selectedEffort)}</span>}
      </button>
      {open && (
        <div ref={card} className="model-card" role="dialog" tabIndex={-1} aria-label={`${t('composer.model')} · ${t('composer.effort')}`}>
          {view === 'main' ? (
            <>
              <div className="mc-top">
                {tiers.length > 0 && <IconButton
                  className={`mc-fast${tier ? ' on' : ''}`}
                  aria-pressed={Boolean(tier)}
                  tooltip="tip"
                  label={fastName(t, tier)}
                  onClick={cycleFast}
                >
                  <Zap size={16} aria-hidden="true" />
                  {tiers.length > 1 && (
                    <span className="mc-fast-steps" aria-hidden="true">
                      {tiers.map((x) => (
                        <i key={x.id} className={x.id === current.fast ? 'on' : undefined} />
                      ))}
                    </span>
                  )}
                </IconButton>}
                <div className="mc-center">
                  {showEffort && <div className="mc-effort">{effortName(selectedEffort)}</div>}
                  <button type="button" className="mc-model" onClick={() => setView('models')}>
                    {modelName} <ChevronRight size={13} aria-hidden="true" />
                  </button>
                </div>
                <IconButton label={t('composer.reset')} disabled={!changed} onClick={onReset}>
                  <RotateCcw size={15} aria-hidden="true" />
                </IconButton>
              </div>
              {efforts.length > 0 && (
                <div className="mc-effort-picker" style={{
                  '--effort-steps': efforts.length,
                  '--step-inset': `${slider.inset}%`,
                  '--fill': `${slider.fill}%`,
                } as CSSProperties}>
                  <input
                    type="range"
                    className={`mc-slider${slider.index < 0 ? ' unselected' : ''}`}
                    min={0}
                    max={efforts.length - 1}
                    step={1}
                    value={slider.value}
                    aria-label={t('composer.effort')}
                    aria-valuetext={effortName(selectedEffort)}
                    onChange={(e) => selectEffort(Number(e.currentTarget.value))}
                    // Clicking the first (or only) stop may not fire a change event
                    // when there was no supported current effort.
                    onClick={(e) => selectEffort(Number(e.currentTarget.value))}
                    onKeyDown={(e) => {
                      if (slider.index >= 0) return; // native integer steps, including Home/End
                      if (!['ArrowLeft', 'ArrowDown', 'ArrowRight', 'ArrowUp', 'Home', 'End'].includes(e.key)) return;
                      e.preventDefault();
                      selectEffort(e.key === 'End' ? efforts.length - 1 : 0);
                    }}
                  />
                  <div className="mc-ticks" aria-hidden="true">
                    {efforts.map((e, i) => (
                      <span key={e} className={i === slider.index ? 'on' : undefined}>
                        {effortName(e)}
                      </span>
                    ))}
                  </div>
                </div>
              )}
            </>
          ) : (
            <>
              <button type="button" className="mc-back" onClick={() => setView('main')}>
                <ChevronLeft size={14} aria-hidden="true" /> {t('composer.model')}
              </button>
              <ul className="mc-models">
                {list.models.map((m) => (
                  <li key={m.id}>
                    <button
                      type="button"
                      className={m.id === current.model ? 'on' : undefined}
                      onClick={() => {
                        const nextEfforts = modelEfforts(list, m.id);
                        const keepEffort = nextEfforts.length === 0 || nextEfforts.includes(current.effort);
                        onChange({ model: m.id, ...(keepEffort ? {} : { effort: '' }) });
                        setView('main');
                      }}
                    >
                      {m.label}
                    </button>
                  </li>
                ))}
              </ul>
            </>
          )}
        </div>
      )}
    </AnchoredPopover>
  );
}
