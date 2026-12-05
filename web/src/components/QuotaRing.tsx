import type { ReactNode } from 'react';
import { useT } from '../i18n';
import type { WindowNames } from '../lib/quota';
import './quota.css';

/** "% left" as a ring: the arc is what remains. Colour comes from CSS (provider tone, or
 *  the warning/critical status colour when the level is low). */
export function QuotaRing({ pct, size, stroke = 3, children }: { pct: number | null; size: number; stroke?: number; children?: ReactNode }) {
  const r = 18 - stroke / 2;
  const c = 2 * Math.PI * r;
  const share = pct == null ? 0 : Math.max(0, Math.min(100, pct)) / 100;
  return (
    <span className="quota-ring" style={{ width: size, height: size }}>
      <svg viewBox="0 0 36 36" width={size} height={size} aria-hidden="true">
        <circle className="quota-ring-track" cx="18" cy="18" r={r} fill="none" strokeWidth={stroke} />
        {share > 0 && (
          <circle
            className="quota-ring-arc"
            cx="18"
            cy="18"
            r={r}
            fill="none"
            strokeWidth={stroke}
            strokeLinecap="round"
            strokeDasharray={`${c * share} ${c}`}
            transform="rotate(-90 18 18)"
          />
        )}
      </svg>
      {children && <span className="quota-ring-center">{children}</span>}
    </span>
  );
}

/** The words windowLabel() needs, in the UI language. */
export function useWindowNames(): WindowNames {
  const { t } = useT();
  return { five: t('acct.five'), week: t('acct.week'), credits: t('quota.extraUsage') };
}
