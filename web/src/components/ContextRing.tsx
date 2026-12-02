import { useEffect, useRef, useState } from 'react';
import { useT } from '../i18n';
import { useSettings } from '../state/app';

/** Short token count: 152k, 1.2M. */
export function fmtTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(n >= 10_000_000 ? 0 : 1)}M`;
  if (n >= 1_000) return `${Math.round(n / 1_000)}k`;
  return String(n);
}

/** Match the idle compactor's 60% window threshold and 100k floor. */
export function compactThreshold(configured: number, size: number): number {
  const windowThreshold = Math.floor(size * 6 / 10);
  return Math.max(100_000, windowThreshold > 0 ? Math.min(configured, windowThreshold) : configured);
}

/** How full the window is, as a level for the ring's colour. */
export function contextLevel(share: number): 'ok' | 'low' | 'critical' {
  return share >= 0.85 ? 'critical' : share >= 0.6 ? 'low' : 'ok';
}

/**
 * Composer foot: how full the conversation's context window is (Orca's context
 * ring). Click for the numbers and, for a session this app runs, "summarise now".
 */
export function ContextRing({
  used,
  window: size,
  compacting,
  disabled = false,
  onCompact,
}: {
  used: number;
  window: number;
  compacting: boolean;
  disabled?: boolean;
  /** Absent: this session cannot be summarised from here. */
  onCompact?: () => void;
}) {
  const { t } = useT();
  const { settings } = useSettings();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const share = size > 0 ? Math.max(0, Math.min(1, used / size)) : 0;
  const pct = Math.round(share * 100);
  const level = contextLevel(share);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('mousedown', onDown, true);
    document.addEventListener('keydown', onKey, true);
    return () => {
      document.removeEventListener('mousedown', onDown, true);
      document.removeEventListener('keydown', onKey, true);
    };
  }, [open]);

  const r = 5.2;
  const c = 2 * Math.PI * r;
  const s = settings.sessions;
  const auto = s.autoCompact !== false;
  const label = t('ctx.ring', { pct: String(pct), used: fmtTokens(used), size: fmtTokens(size) });

  return (
    <div className="quota-ring-wrap" ref={ref}>
      <button
        type="button"
        className={`ctx-ring lv-${level}${compacting ? ' busy' : ''}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={label}
        data-tip={label}
        onClick={() => setOpen((v) => !v)}
      >
        <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
          <circle cx="7" cy="7" r={r} fill="none" stroke="currentColor" strokeOpacity="0.2" strokeWidth="2" />
          <circle
            cx="7"
            cy="7"
            r={r}
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeDasharray={`${c * share} ${c}`}
            transform="rotate(-90 7 7)"
          />
        </svg>
        <span className="ctx-pct">{pct}%</span>
      </button>
      {open && (
        <div className="quota-card ctx-card" role="dialog" aria-label={t('ctx.title')}>
          <div className="qr-head">
            <span className="muted">{t('ctx.title')}</span>
          </div>
          <div className="qr-line">
            <span>{t('ctx.used', { used: fmtTokens(used), size: fmtTokens(size) })}</span>
            <b className={`lv-${level}`}>{pct}%</b>
          </div>
          <div className={`qr-bar lv-${level}`}>
            <span style={{ width: `${pct}%` }} />
          </div>
          <p className="muted small ctx-help">{t('ctx.help')}</p>
          {onCompact ? (
            <>
              <p className="muted small">
                {auto
                  ? t('ctx.auto', { minutes: String(s.compactIdleMinutes ?? 54), tokens: fmtTokens(compactThreshold(s.compactMinTokens ?? 200_000, size)) })
                  : t('ctx.autoOff')}
              </p>
              <button
                type="button"
                className="btn btn-small"
                disabled={compacting || disabled}
                onClick={() => {
                  onCompact();
                  setOpen(false);
                }}
              >
                {compacting ? t('ctx.compacting') : t('ctx.compactNow')}
              </button>
            </>
          ) : (
            <p className="muted small">{t('ctx.notOwned')}</p>
          )}
        </div>
      )}
    </div>
  );
}
