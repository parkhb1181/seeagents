import { IconButton, InlineError, Button } from './common';
import { useEffect, useLayoutEffect, useId, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { Check, Copy, LoaderCircle, X } from 'lucide-react';
import { copyText } from '../lib/actions';
import { useT, type TKey } from '../i18n';
import { splitRedacted } from '../lib/blocks';
import { fmtPercent, quotaLevel } from '../lib/format';
import type { Expression } from '../lib/status';
import type { AgentStatus } from '../types';

const INK = '#111111';
const ACCENT = '#B6FF00';

/** The mark: neon rounded square with two eyes. The expression mirrors the most urgent session. */
export function Mark({ size = 22, expression = 'idle' }: { size?: number; expression?: Expression }) {
  const small = size <= 24;
  let face: ReactNode;
  if (expression === 'running') {
    face = (
      <>
        <circle cx="20" cy="33" r="11" fill="#FFFFFF" stroke={INK} strokeWidth={small ? 4.4 : 3.4} />
        <circle cx="44" cy="33" r="11" fill="#FFFFFF" stroke={INK} strokeWidth={small ? 4.4 : 3.4} />
        <circle cx="22.5" cy="36" r="4.6" fill={INK} />
        <circle cx="46.5" cy="36" r="4.6" fill={INK} />
        <path d="M9 31A11 11 0 0 1 31 31Z" fill={INK} />
        <path d="M33 31A11 11 0 0 1 55 31Z" fill={INK} />
      </>
    );
  } else if (expression === 'needs') {
    face = (
      <>
        <rect x="30.7" y="4.5" width="2.6" height="7.5" rx="1.3" fill={INK} />
        <circle cx="32" cy="15.2" r="1.5" fill={INK} />
        <circle cx="19.5" cy="36" r="12.2" fill="#FFFFFF" stroke={INK} strokeWidth={small ? 4.4 : 3.4} />
        <circle cx="44.5" cy="36" r="12.2" fill="#FFFFFF" stroke={INK} strokeWidth={small ? 4.4 : 3.4} />
        <circle cx="19.5" cy="36" r="3.3" fill={INK} />
        <circle cx="44.5" cy="36" r="3.3" fill={INK} />
      </>
    );
  } else if (expression === 'done') {
    face = (
      <path
        d="M10 37C12.8 27 25.2 27 28 37M36 37C38.8 27 51.2 27 54 37"
        fill="none"
        stroke={INK}
        strokeWidth="4.8"
        strokeLinecap="round"
      />
    );
  } else if (expression === 'failed') {
    face = (
      <path
        d="M13 26L26 39M26 26L13 39M38 26L51 39M51 26L38 39"
        fill="none"
        stroke={INK}
        strokeWidth="4.8"
        strokeLinecap="round"
      />
    );
  } else if (small) {
    face = (
      <>
        <circle cx="19.5" cy="32" r="12.5" fill="#FFFFFF" stroke={INK} strokeWidth="4.6" />
        <circle cx="44.5" cy="32" r="12.5" fill="#FFFFFF" stroke={INK} strokeWidth="4.6" />
        <circle cx="23.5" cy="32" r="6.2" fill={INK} />
        <circle cx="48.5" cy="32" r="6.2" fill={INK} />
      </>
    );
  } else {
    face = (
      <>
        <circle cx="20" cy="33" r="11" fill="#FFFFFF" stroke={INK} strokeWidth="3.4" />
        <circle cx="44" cy="33" r="11" fill="#FFFFFF" stroke={INK} strokeWidth="3.4" />
        <circle cx="23.6" cy="32" r="5" fill={INK} />
        <circle cx="47.6" cy="32" r="5" fill={INK} />
        <circle cx="25.2" cy="30.3" r="1.5" fill="#FFFFFF" />
        <circle cx="49.2" cy="30.3" r="1.5" fill="#FFFFFF" />
      </>
    );
  }
  return (
    <svg aria-hidden="true" className="mark" width={size} height={size} viewBox="0 0 64 64">
      <rect width="64" height="64" rx={small ? 14 : 15} fill={ACCENT} />
      {face}
    </svg>
  );
}

/** "S" + two-eye glyph + "Agents". The "ee" is always the glyph; the accessible name is "SeeAgents". */
export function Wordmark({ size = 15 }: { size?: number }) {
  return (
    <span role="img" aria-label="SeeAgents" className="wordmark" style={{ fontSize: size }}>
      <span aria-hidden="true">S</span>
      <svg aria-hidden="true" viewBox="0 0 49 26" height="0.72em" width="1.36em">
        <circle cx="12" cy="13" r="10" fill="#FFFFFF" stroke="currentColor" strokeWidth="3" />
        <circle cx="37" cy="13" r="10" fill="#FFFFFF" stroke="currentColor" strokeWidth="3" />
        <circle cx="15.5" cy="12.2" r="4.6" fill={INK} />
        <circle cx="40.5" cy="12.2" r="4.6" fill={INK} />
      </svg>
      <span aria-hidden="true">Agents</span>
    </span>
  );
}

/** Status is always a distinct shape (● ◆ ▲ ○ ✓) — colour is only reinforcement. */
/**
 * Subagent glyph: a thin-lined robot head (one antenna, two eyes), no fill, so it
 * reads as "agent" without shouting. Coloured by `currentColor`.
 */
export function AgentMark({
  size = 12,
  label,
  status,
}: {
  size?: number;
  label?: string;
  /** Colour the robot by state (subagent rows have no separate status dot). */
  status?: AgentStatus;
}) {
  return (
    <svg
      className={`agent-mark${status ? ` agent-st-${status}` : ''}`}
      style={status === 'running' ? { overflow: 'visible' } : undefined}
      width={size}
      height={size}
      viewBox="0 0 12 12"
      fill="none"
      role={label ? 'img' : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
    >
      {status === 'running' && (
        // Working: a ripple spreads out of the robot, like the session dot.
        <circle className="ripple" cx="6" cy="6.9" r="4.6" fill="none" stroke="currentColor" strokeWidth="0.8" />
      )}
      <line x1="6" y1="1" x2="6" y2="3" stroke="currentColor" strokeWidth="1.1" strokeLinecap="round" />
      <rect x="1.8" y="3.4" width="8.4" height="7" rx="2" stroke="currentColor" strokeWidth="1.1" />
      <circle cx="4.5" cy="6.8" r="0.8" fill="currentColor" />
      <circle cx="7.5" cy="6.8" r="0.8" fill="currentColor" />
    </svg>
  );
}

/**
 * One circle per state, told apart by colour and by shape:
 * needs (amber, filled, slow blink) · failed (red, filled) · running (lime, filled, pulse)
 * · done and not yet seen (blue, filled) · done and seen (grey ring) · stopped (grey ring + centre dot).
 */
/**
 * Which agent runs a session: a small glyph in that service's colour (shapes are our
 * own, not company logos). Claude a clay spark, Codex a terminal prompt (`>_`),
 * Antigravity a blue four-point star.
 */
export function ProviderMark({ provider, size = 13, title }: { provider: string; size?: number; title?: string }) {
  const body =
    provider === 'claude' ? (
      <g stroke="currentColor" strokeWidth="1.5" strokeLinecap="round">
        <line x1="6" y1="1.2" x2="6" y2="10.8" />
        <line x1="1.2" y1="6" x2="10.8" y2="6" />
        <line x1="2.6" y1="2.6" x2="9.4" y2="9.4" />
        <line x1="2.6" y1="9.4" x2="9.4" y2="2.6" />
      </g>
    ) : provider === 'codex' ? (
      // A terminal prompt `>_` in a rounded square: Codex is a command-line agent.
      <g fill="none" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round">
        <rect x="0.9" y="1.6" width="10.2" height="8.8" rx="2.2" strokeWidth="1.1" />
        <path d="M3.3 4.4 5.2 6 3.3 7.6" strokeWidth="1.3" />
        <line x1="6.4" y1="7.7" x2="8.8" y2="7.7" strokeWidth="1.3" />
      </g>
    ) : (
      <path d="M6 0.8C6.5 4 8 5.5 11.2 6 8 6.5 6.5 8 6 11.2 5.5 8 4 6.5 0.8 6 4 5.5 5.5 4 6 0.8Z" fill="currentColor" />
    );
  return (
    <svg
      className={`prov-mark prov-${provider}`}
      width={size}
      height={size}
      viewBox="0 0 12 12"
      role={title ? 'img' : undefined}
      aria-label={title}
      aria-hidden={title ? undefined : true}
    >
      {title && <title>{title}</title>}
      {body}
    </svg>
  );
}

export function StatusDot({
  status,
  size = 9,
  unseen = false,
  researching = false,
}: {
  status: AgentStatus;
  size?: number;
  unseen?: boolean;
  /** Running and looking something up: a small magnifier that sweeps. */
  researching?: boolean;
}) {
  const s = size;
  if (status === 'running' && researching) {
    return (
      <svg aria-hidden="true" width={s + 3} height={s + 3} viewBox="0 0 12 12" className="dot dot-running dot-research">
        <g className="lens">
          <circle cx="5" cy="5" r="3.1" fill="none" stroke="currentColor" strokeWidth="1.4" />
          <line x1="7.3" y1="7.3" x2="10.4" y2="10.4" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
        </g>
      </svg>
    );
  }
  const variant = status === 'done' && unseen ? 'done-new' : status;
  const common = {
    'aria-hidden': true,
    width: s + 2,
    height: s + 2,
    viewBox: '0 0 12 12',
    className: `dot dot-${variant}`,
  } as const;
  if (status === 'running') {
    // A solid dot with a thin ripple spreading out of it: alive and working, not "loading".
    return (
      <svg {...common} style={{ overflow: 'visible' }}>
        <circle cx="6" cy="6" r="2.8" fill="currentColor" />
        <circle className="ripple" cx="6" cy="6" r="2.8" fill="none" stroke="currentColor" strokeWidth="1" />
      </svg>
    );
  }
  if (status === 'done' && !unseen) {
    return (
      <svg {...common}>
        <circle cx="6" cy="6" r="3.9" fill="none" stroke="currentColor" strokeWidth="1.5" />
      </svg>
    );
  }
  if (status === 'stopped') {
    return (
      <svg {...common}>
        <circle cx="6" cy="6" r="3.9" fill="none" stroke="currentColor" strokeWidth="1.5" />
        <circle cx="6" cy="6" r="1.4" fill="currentColor" />
      </svg>
    );
  }
  return (
    <svg {...common}>
      <circle cx="6" cy="6" r="4.4" fill="currentColor" />
    </svg>
  );
}

export function StatusBadge({ status }: { status: AgentStatus }) {
  const { t } = useT();
  return (
    <span className={`status-badge st-${status}`}>
      <StatusDot status={status} />
      {t(`status.${status}`)}
    </span>
  );
}

export function Switch({
  checked,
  onChange,
  label,
  disabled,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      className="switch"
      onClick={() => onChange(!checked)}
    >
      <span />
    </button>
  );
}

/** Remaining-quota bar. Grey by default; amber under 20%, red under 5% — always with the number next to it. */
export function QuotaBar({ label, remaining, thick }: { label: string; remaining: number | null | undefined; thick?: boolean }) {
  const { t } = useT();
  const level = quotaLevel(remaining);
  const value = typeof remaining === 'number' ? Math.max(0, Math.min(100, remaining)) : 0;
  return (
    <div className={`quota lv-${level}${thick ? ' quota-thick' : ''}`}>
      <span className="quota-label">{label}</span>
      <div
        className="quota-track"
        role="meter"
        aria-label={t('acct.meterAria', { label })}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={level === 'unknown' ? undefined : Math.round(value)}
        aria-valuetext={level === 'unknown' ? t('acct.noData') : t('acct.left', { pct: Math.round(value) })}
      >
        <div style={{ width: `${value}%` }} />
      </div>
      <span className="quota-value">
        {level === 'critical' ? '▲ ' : level === 'low' ? '◆ ' : ''}
        {fmtPercent(remaining)}
      </span>
    </div>
  );
}

/** Plain text with redaction markers rendered as a localized "hidden" chip. */
export function RichText({ text }: { text: string }) {
  const { t } = useT();
  const parts = splitRedacted(text);
  if (parts.length === 1) return <>{text}</>;
  return (
    <>
      {parts.map((part, i) =>
        i % 2 === 1 ? (
          <span key={i} className="chip-hidden">
            {t('tx.hidden')}
          </span>
        ) : (
          part
        ),
      )}
    </>
  );
}

export function Dialog({
  title,
  onClose,
  children,
  wide,
}: {
  title: string;
  onClose: () => void;
  children: ReactNode;
  wide?: boolean;
}) {
  const { t } = useT();
  const id = useId();
  const ref = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  closeRef.current = onClose;

  useLayoutEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    const node = ref.current;
    const root = document.getElementById('root');
    const wasInert = root?.inert ?? false;
    if (root) root.inert = true;
    const focusable = () =>
      Array.from(
        node?.querySelectorAll<HTMLElement>(
          'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled])',
        ) ?? [],
      ).filter(el => el.tabIndex >= 0 && el.getClientRects().length > 0);
    const initial = node?.querySelector<HTMLElement>('[data-dialog-initial]');
    const items = focusable();
    (initial ?? items[1] ?? items[0] ?? node)?.focus({ preventScroll: true });
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing || e.keyCode === 229) return;
      if (e.key === 'Escape') {
        e.stopPropagation();
        closeRef.current();
      } else if (e.key === 'Tab') {
        const items = focusable();
        if (items.length === 0) return;
        const first = items[0];
        const lastItem = items[items.length - 1];
        if (!node?.contains(document.activeElement)) {
          e.preventDefault();
          (e.shiftKey ? lastItem : first).focus();
        } else if (e.shiftKey && document.activeElement === first) {
          e.preventDefault();
          lastItem.focus();
        } else if (!e.shiftKey && document.activeElement === lastItem) {
          e.preventDefault();
          first.focus();
        }
      }
    };
    document.addEventListener('keydown', onKey, true);
    return () => {
      document.removeEventListener('keydown', onKey, true);
      if (root) root.inert = wasInert;
      previous?.focus?.({ preventScroll: true });
    };
  }, []);

  const dialog = (
    <div className="dialog-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={ref} role="dialog" aria-modal="true" aria-labelledby={id} tabIndex={-1} className={`dialog${wide ? ' dialog-wide' : ''}`}>
        <header className="dialog-head">
          <h2 id={id}>{title}</h2>
          <IconButton label={t('common.close')} tooltip="none" onClick={onClose}>
            <X size={16} aria-hidden="true" />
          </IconButton>
        </header>
        <div className="dialog-body">{children}</div>
      </div>
    </div>
  );
  return typeof document === 'undefined' ? dialog : createPortal(dialog, document.body);
}

export function ConfirmDialog({ title, onClose, confirmLabel, onConfirm, disabled, busy, busyLabel, children }: {
  title: string;
  onClose: () => void;
  confirmLabel: string;
  onConfirm: () => void;
  disabled?: boolean;
  /** The confirmed action is in flight: both buttons wait, and the dialog cannot be dismissed. */
  busy?: boolean;
  /** Shown on the confirm button while `busy` (defaults to `confirmLabel`). */
  busyLabel?: string;
  children: ReactNode;
}) {
  const { t } = useT();
  const close = () => { if (!busy) onClose(); };
  return (
    <Dialog title={title} onClose={close}>
      {children}
      <div className="btn-row">
        <Button type="button" variant="danger" disabled={disabled || busy} aria-busy={busy || undefined}
          onClick={() => { if (!busy) onConfirm(); }}>
          {busy && <LoaderCircle size={14} className="spin" aria-hidden="true" />}
          {busy ? (busyLabel ?? confirmLabel) : confirmLabel}
        </Button>
        <Button type="button" data-dialog-initial disabled={busy} onClick={close}>{t('common.cancel')}</Button>
      </div>
      {busy && <span className="sr-only" role="status">{busyLabel ?? confirmLabel}</span>}
    </Dialog>
  );
}

/** A quiet "loading" line: a small spinner and muted text, no card. It waits a moment before
 *  showing so a fast load never flashes it. */
export function Loading({ delay = 300 }: { delay?: number }) {
  const { t } = useT();
  const [shown, setShown] = useState(delay <= 0);
  useEffect(() => {
    if (delay <= 0) return;
    const timer = setTimeout(() => setShown(true), delay);
    return () => clearTimeout(timer);
  }, [delay]);
  return (
    <div className="loading-quiet" role="status" aria-label={t('common.loading')}>
      {shown && <><LoaderCircle size={15} className="spin" aria-hidden="true" /><span>{t('common.loading')}</span></>}
    </div>
  );
}

export function Skeleton({ lines = 3 }: { lines?: number }) {
  const { t } = useT();
  return (
    <div className="skeleton" role="status" aria-label={t('common.loading')}>
      {Array.from({ length: lines }, (_, i) => (
        <span key={i} style={{ width: `${88 - ((i * 23) % 45)}%` }} />
      ))}
    </div>
  );
}

export function StateCard({
  title,
  body,
  action,
  tone,
  children,
}: {
  title: string;
  body?: string;
  action?: { label: string; onClick: () => void };
  tone?: 'error';
  children?: ReactNode;
}) {
  return (
    <div className={`state-card${tone === 'error' ? ' state-error' : ''}`} role={tone === 'error' ? 'alert' : undefined}>
      <h2>{title}</h2>
      {body && <p>{body}</p>}
      {children}
      {action && (
        <Button type="button" onClick={action.onClick}>
          {action.label}
        </Button>
      )}
    </div>
  );
}

/** How long a load may look like an ordinary skeleton before it says it is still working. */
export const SLOW_LOAD_MS = 4000;

/** A skeleton that, after a few seconds, says the (local log) read is still going. */
export function SlowSkeleton({ lines = 6 }: { lines?: number }) {
  const { t } = useT();
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setSlow(true), SLOW_LOAD_MS);
    return () => window.clearTimeout(timer);
  }, []);
  return (
    <>
      {slow && <p className="muted small" role="status">{t('common.slowLoading')}</p>}
      <Skeleton lines={lines} />
    </>
  );
}

export function ListState({ error, errorKey = 'common.failed', loading, title, body, onRetry, slow }: {
  error: string | null; errorKey?: TKey; loading: boolean; title: string; body: string;
  onRetry?: () => void;
  /** The load reads local logs and can take a while: say so after a few seconds. */
  slow?: boolean;
}) {
  const { t } = useT();
  if (error) return (
    <InlineError>
      {t(errorKey, { msg: error })}
      {onRetry && <> <button type="button" className="link-btn" onClick={onRetry}>{t('common.retry')}</button></>}
    </InlineError>
  );
  if (loading) return slow ? <SlowSkeleton /> : <Skeleton lines={6} />;
  return <StateCard title={title} body={body} />;
}

/** Small copy button: the icon turns into a check (and the label into "Copied") for a moment. */
export function CopyButton({ text, label, className }: { text: string | (() => string); label?: string; className?: string }) {
  const { t } = useT();
  const [state, setState] = useState<'idle' | 'ok' | 'fail'>('idle');
  const timer = useRef<number | null>(null);
  useEffect(() => () => {
    if (timer.current !== null) window.clearTimeout(timer.current);
  }, []);
  const name = state === 'ok' ? t('act.copied') : state === 'fail' ? t('act.copyFailed') : (label ?? t('act.copy'));
  return (
    <IconButton
      className={`icon-sm${state === 'ok' ? ' is-copied' : ''}${className ? ` ${className}` : ''}`}
      label={name}
      onClick={() => {
        copyText(typeof text === 'function' ? text() : text).then(
          () => setState('ok'),
          () => setState('fail'),
        );
        if (timer.current !== null) window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => setState('idle'), 1500);
      }}
    >
      {state === 'ok' ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
    </IconButton>
  );
}
