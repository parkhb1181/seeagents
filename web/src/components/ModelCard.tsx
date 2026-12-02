import { useReducedMotion } from '../lib/useLive';
import { usePopoverFocus } from './usePopoverFocus';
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
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (openSignal > 0) {
      setOpen(true);
      setView('main');
    }
  }, [openSignal]);

  const model = list.models.find((m) => m.id === current.model);
  const efforts = model?.efforts.length ? model.efforts : list.efforts;
  const tiers: FastTier[] = model?.fast.length ? model.fast : list.fast;
  const at = Math.max(0, efforts.indexOf(current.effort));
  const tier = tiers.find((x) => x.id === current.fast);
  const effortName = (e: string) => (e ? effortLabel(t, e) : t('composer.modelDefault'));
  const modelName = model?.label ?? (current.model || t('composer.modelDefault'));

  usePopoverFocus(ref, open, () => setOpen(false));

  const cycleFast = () => {
    const i = tiers.findIndex((x) => x.id === current.fast);
    const next = i + 1 < tiers.length ? tiers[i + 1].id : '';
    onChange({ fast: next });
  };
  // The handle follows the pointer smoothly (fine steps); the effort snaps to the
  // nearest level as it passes, and the handle glides onto it when released.
  const last = Math.max(1, efforts.length - 1);
  const [pos, setPos] = useState<number | null>(null);
  const reduce = useReducedMotion();
  const glide = useRef<number | null>(null);
  const shown = pos ?? at;
  const fill = efforts.length > 1 ? (shown / last) * 100 : 100;
  const settle = (from: number) => {
    const to = Math.round(from);
    const start = performance.now();
    if (glide.current) cancelAnimationFrame(glide.current);
    if (reduce) { setPos(null); return; }
    const step = (now: number) => {
      const k = Math.min(1, (now - start) / 140);
      const eased = 1 - (1 - k) * (1 - k);
      setPos(from + (to - from) * eased);
      if (k < 1) glide.current = requestAnimationFrame(step);
      else setPos(null);
    };
    glide.current = requestAnimationFrame(step);
  };
  useEffect(() => {
    if (reduce) setPos(null);
    return () => { if (glide.current) cancelAnimationFrame(glide.current); };
  }, [reduce]);
  const previousView = useRef(view);
  useEffect(() => {
    if (open && previousView.current !== view) {
      ref.current?.querySelector<HTMLButtonElement>(view === 'models' ? '.mc-back' : '.mc-model')?.focus();
    }
    previousView.current = view;
  }, [open, view]);
  const changed = Boolean(chosen.model || chosen.effort || chosen.fast);

  return (
    <div className="model-card-wrap" ref={ref}>
      <button
        type="button"
        className="foot-pick"
        aria-haspopup="dialog"
        aria-expanded={open}
        title={`${modelName} · ${effortName(current.effort)}`}
        onClick={() => {
          setOpen((v) => !v);
          setView('main');
        }}
      >
        <Zap size={12} className={tier ? 'fast-on' : 'fast-off'} aria-hidden="true" />
        {tier && <span className="sr-only">{fastName(t, tier)}</span>}
        <span className="model-label">{modelName}</span> <span className="model-effort-label">{effortName(current.effort)}</span>
      </button>
      {open && (
        <div className="model-card" role="dialog" tabIndex={-1} aria-label={`${t('composer.model')} · ${t('composer.effort')}`}>
          {view === 'main' ? (
            <>
              <div className="mc-top">
                <button
                  type="button"
                  className={`icon-btn mc-fast${tier ? ' on' : ''}`}
                  aria-pressed={Boolean(tier)}
                  disabled={tiers.length === 0}
                  data-tip={fastName(t, tier)}
                  aria-label={fastName(t, tier)}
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
                </button>
                <div className="mc-center">
                  <div className="mc-effort">{effortName(efforts[Math.round(shown)] ?? current.effort)}</div>
                  <button type="button" className="mc-model" onClick={() => setView('models')}>
                    {modelName} <ChevronRight size={13} aria-hidden="true" />
                  </button>
                </div>
                <button type="button" className="icon-btn" title={t('composer.reset')} aria-label={t('composer.reset')} disabled={!changed} onClick={onReset}>
                  <RotateCcw size={15} aria-hidden="true" />
                </button>
              </div>
              {efforts.length > 0 && (
                <>
                  <input
                    type="range"
                    className="mc-slider"
                    min={0}
                    max={efforts.length - 1}
                    step={0.01}
                    value={shown}
                    aria-label={t('composer.effort')}
                    aria-valuetext={effortName(efforts[Math.round(shown)])}
                    style={{ '--fill': `${fill}%` } as CSSProperties}
                    onChange={(e) => {
                      const v = Number(e.target.value);
                      setPos(v);
                      const snapped = efforts[Math.round(v)];
                      if (snapped && snapped !== current.effort) onChange({ effort: snapped });
                    }}
                    onPointerUp={(e) => settle(Number((e.target as HTMLInputElement).value))}
                    onKeyDown={(e) => {
                      const step = { ArrowLeft: -1, ArrowDown: -1, ArrowRight: 1, ArrowUp: 1 }[e.key];
                      if (!step) return;
                      e.preventDefault();
                      if (glide.current) cancelAnimationFrame(glide.current);
                      setPos(null);
                      const next = efforts[Math.max(0, Math.min(efforts.length - 1, at + step))];
                      if (next !== current.effort) onChange({ effort: next });
                    }}
                    onBlur={() => pos !== null && settle(pos)}
                  />
                  <div className="mc-ticks" aria-hidden="true">
                    {efforts.map((e, i) => (
                      <span key={e} className={i === Math.round(shown) ? 'on' : undefined}>
                        {effortName(e)}
                      </span>
                    ))}
                  </div>
                </>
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
                        const keepEffort = m.efforts.length === 0 || m.efforts.includes(current.effort);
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
    </div>
  );
}
