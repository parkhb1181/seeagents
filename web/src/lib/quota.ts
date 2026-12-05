import type { QuotaWindow } from '../types';

/** Paid-credit balances are not a plan limit: they never bind and have no reset. */
const CREDIT_WINDOW = /^claude-extra-usage$|^extra usage\b/i;

export function isCreditWindow(w: Pick<QuotaWindow, 'id' | 'label'>): boolean {
  return CREDIT_WINDOW.test(w.id) || CREDIT_WINDOW.test(w.label);
}

/** Share of a limit still left, 0–100, or null when the provider did not report it. */
export function percentLeft(w: Pick<QuotaWindow, 'remaining_percent'> | null | undefined): number | null {
  const left = w?.remaining_percent;
  if (left == null || Number.isNaN(left)) return null;
  return Math.max(0, Math.min(100, left));
}

/** A limit for the whole plan ("Session (5h)", "Weekly (7d)"), not one scoped to a model. */
export function isOverallWindow(w: Pick<QuotaWindow, 'id' | 'label'>): boolean {
  if (isCreditWindow(w)) return false;
  if (w.id === 'five_hour' || w.id === 'seven_day') return true;
  const label = w.label.trim().replace(/\s*\((?:5h|7d)\)$/i, '');
  return /^(?:session|5h|five[ _-]?hour|weekly|week|7d|seven[ _-]?day)$/i.test(label);
}

/**
 * The limit an account's ring shows: the plan-wide limit (5h or weekly, all models) with the
 * least left, so the ring tracks total usage rather than one model. Accounts that report only
 * model-scoped limits fall back to the scoped limit with the least left. Ties go to the one
 * that resets later, since it blocks for longer. Credit balances and windows without a
 * reading are skipped.
 */
export function headlineWindow(windows: QuotaWindow[]): QuotaWindow | null {
  return leastLeft(windows.filter(isOverallWindow)) ?? leastLeft(windows);
}

function leastLeft(windows: QuotaWindow[]): QuotaWindow | null {
  let best: QuotaWindow | null = null;
  let bestLeft = Infinity;
  for (const w of windows) {
    if (isCreditWindow(w)) continue;
    const left = percentLeft(w);
    if (left === null) continue;
    if (left < bestLeft || (left === bestLeft && best && resetMs(w) > resetMs(best))) {
      best = w;
      bestLeft = left;
    }
  }
  return best;
}

function resetMs(w: QuotaWindow): number {
  const t = w.resets_at ? Date.parse(w.resets_at) : NaN;
  return Number.isNaN(t) ? -Infinity : t;
}

export interface WindowNames {
  five: string;
  week: string;
  credits: string;
}

/**
 * Translate the English window labels the providers report ("Session (5h)", "Weekly (7d)",
 * "Opus Weekly", "Codex Spark Session", "Gemini Weekly (7d)") into "5h" / "Weekly" words of
 * the UI language, keeping model names as they are: "주간 · Opus". Unknown labels (model ids)
 * pass through untouched.
 */
export function windowLabel(w: Pick<QuotaWindow, 'id' | 'label'>, names: WindowNames): string {
  if (isCreditWindow(w)) return names.credits;
  const id = w.id;
  if (id === 'five_hour') return names.five;
  if (id === 'seven_day') return names.week;
  const label = w.label.trim().replace(/\s*\((?:5h|7d)\)$/i, '');
  if (/^(?:session|5h|five[ _-]?hour)$/i.test(label)) return names.five;
  if (/^(?:weekly|week|7d|seven[ _-]?day)$/i.test(label)) return names.week;
  const scoped = label.match(/^(.+?)\s+(session|weekly)$/i);
  if (scoped) return `${scoped[2].toLowerCase() === 'session' ? names.five : names.week} · ${scoped[1]}`;
  return w.label;
}
