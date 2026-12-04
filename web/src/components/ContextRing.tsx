import { useId, useRef, useState } from 'react';
import type { BoardSession, TokenUsage } from '../types';
import { useT } from '../i18n';
import { ProgressRing } from './common';
import { usePopoverFocus } from './usePopoverFocus';

export function fmtTokens(n: number): string {
  if (n >= 1_000_000) return `${Number((n / 1_000_000).toFixed(1))}M`;
  if (n >= 1_000) return `${Number((n / 1_000).toFixed(n < 10_000 ? 1 : 0))}K`;
  return String(n);
}

function contextShare(context: BoardSession['context']) {
  return context && context.window > 0 ? Math.max(0, Math.min(1, context.used / context.window)) : null;
}

export function UsageSummary({ label, tokens }: { label: string; tokens: TokenUsage }) {
  const { t } = useT();
  const format = (n: number) => (tokens.estimated ? '≈' : '') + fmtTokens(n);
  return <>
    <strong>{label}</strong>
    <span>{t('ctx.io', { input: format(tokens.input), output: format(tokens.output) })}</span>
    <span>{t('ctx.cache', { read: format(tokens.cache_read), write: format(tokens.cache_creation) })}</span>
  </>;
}

export function ContextRing({ context, tokens, compacting }: {
  context: BoardSession['context']; tokens: TokenUsage; compacting: boolean;
}) {
  const { t } = useT();
  const share = contextShare(context);
  const label = share !== null && context
    ? t('ctx.ring', { pct: Math.round(share * 100), used: fmtTokens(context.used), size: fmtTokens(context.window) })
    : t('ctx.unknown');
  const level = share === null ? 'unknown' : share >= 0.85 ? 'critical' : share >= 0.6 ? 'low' : 'ok';
  const [mode, setMode] = useState<'hover' | 'pinned' | null>(null);
  const wrap = useRef<HTMLDivElement>(null);
  const id = useId();
  // Hover previews leave the caret in the composer. Clicking pins the same card.
  usePopoverFocus(wrap, mode === 'pinned', () => setMode(null));
  return <div ref={wrap} className="ctx-wrap"
    onPointerEnter={e => { if (e.pointerType === 'mouse') setMode(m => m ?? 'hover'); }}
    onPointerLeave={() => setMode(m => m === 'hover' ? null : m)}>
    <button type="button" className={`ctx-ring lv-${level}${compacting ? ' busy' : ''}`}
      aria-label={label} aria-haspopup="dialog" aria-expanded={mode !== null} aria-controls={mode ? id : undefined}
      onClick={() => setMode(m => m === 'pinned' ? null : 'pinned')}>
      <ProgressRing size={17} share={share ?? 0} />
    </button>
    {mode && <div id={id} className="ctx-card" role="dialog" tabIndex={-1} aria-label={t('ctx.title')}>
      <UsageSummary label={label} tokens={tokens} />
    </div>}
  </div>;
}
