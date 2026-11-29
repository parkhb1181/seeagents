import { useEffect, useId, useRef, type ReactNode } from 'react';
import { X } from 'lucide-react';
import { useT } from '../i18n';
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
export function StatusDot({ status, size = 9 }: { status: AgentStatus; size?: number }) {
  const s = size;
  const common = { 'aria-hidden': true, width: s + 2, height: s + 2, viewBox: '0 0 12 12', className: `dot dot-${status}` } as const;
  if (status === 'needs') {
    return (
      <svg {...common}>
        <rect x="2.2" y="2.2" width="7.6" height="7.6" transform="rotate(45 6 6)" fill="currentColor" />
      </svg>
    );
  }
  if (status === 'failed') {
    return (
      <svg {...common}>
        <path d="M6 1.2 11.2 10.6H0.8Z" fill="currentColor" />
      </svg>
    );
  }
  if (status === 'stopped') {
    return (
      <svg {...common}>
        <circle cx="6" cy="6" r="4.2" fill="none" stroke="currentColor" strokeWidth="1.8" />
      </svg>
    );
  }
  if (status === 'done') {
    return (
      <svg {...common}>
        <path d="M2 6.4 4.8 9.2 10 3.2" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    );
  }
  return (
    <svg {...common}>
      <circle cx="6" cy="6" r="4.6" fill="currentColor" />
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

  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    const node = ref.current;
    const focusable = () =>
      Array.from(
        node?.querySelectorAll<HTMLElement>(
          'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled])',
        ) ?? [],
      );
    (focusable()[1] ?? focusable()[0] ?? node)?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        closeRef.current();
      } else if (e.key === 'Tab') {
        const items = focusable();
        if (items.length === 0) return;
        const first = items[0];
        const lastItem = items[items.length - 1];
        if (e.shiftKey && document.activeElement === first) {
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
      previous?.focus?.();
    };
  }, []);

  return (
    <div className="dialog-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={ref} role="dialog" aria-modal="true" aria-labelledby={id} tabIndex={-1} className={`dialog${wide ? ' dialog-wide' : ''}`}>
        <header className="dialog-head">
          <h2 id={id}>{title}</h2>
          <button type="button" className="icon-btn" aria-label={t('common.close')} onClick={onClose}>
            <X size={16} aria-hidden="true" />
          </button>
        </header>
        <div className="dialog-body">{children}</div>
      </div>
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
        <button type="button" className="btn" onClick={action.onClick}>
          {action.label}
        </button>
      )}
    </div>
  );
}
